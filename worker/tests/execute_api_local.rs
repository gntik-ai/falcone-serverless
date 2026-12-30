//! Local tests of the worker's HTTP execution API: a real server on loopback sockets, guests
//! compiled from WAT, and a test platform at the system boundary. Tests synchronize on
//! server-side events (guest start, setup, cache stages, slot release) and never on fixed
//! sleeps. Each test starts its own server, so capacity and state are never shared.
#![cfg(target_os = "linux")]

use falcone_serverless_worker::api::Ceilings;
use falcone_serverless_worker::host::{Bindings, Context, HostError, Operation, Reply};
use falcone_serverless_worker::server::{
    Deadlines, Platform, Secret, Server, ServerConfig, Unavailable,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[path = "support/execute_api_fixtures.rs"]
pub mod support;
use support::*;

/// A guest that announces itself, then calls the host's invocation context for ever. Each
/// call returns a string, so its allocator hands out one buffer every time: with the shared
/// fixtures' bump allocator a fast host exhausts the memory before the deadline.
fn calling() -> Vec<u8> {
    let wat = format!(
        r#"(component
      (import "falcone:host/progress@0.2.0" (instance $progress
        (type $error-type (variant (case "denied") (case "limit-exceeded") (case "timeout") (case "cancelled")))
        (export "host-error" (type $error (eq $error-type)))
        (export "report" (func (param "completed" u64) (param "total" u64) (param "message" string) (result (result (error $error)))))))
      (import "falcone:host/invocation-context@0.2.0" (instance $context
        (export "invocation-key" (func (result string)))))
      (type $bytes (list u8))
      (type $herror (variant (case "invalid-input" string) (case "failed" string)))
      (type $result (result $bytes (error $herror)))
      (type $handle (func (param "params" $bytes) (result $result)))
      (core module $libc
        (memory (export "memory") 64)
        (func (export "realloc") (param i32 i32 i32 i32) (result i32)
          (i32.const 65536)))
      (core instance $libc (instantiate $libc))
      (alias core export $libc "memory" (core memory $memory))
      (alias core export $libc "realloc" (core func $realloc))
      (alias export $progress "report" (func $report))
      (core func $report (canon lower (func $report) (memory $memory)))
      (alias export $context "invocation-key" (func $key))
      (core func $key (canon lower (func $key) (memory $memory) (realloc (func $realloc))))
      (core module $guest
        (import "host" "report" (func $report (param i64 i64 i32 i32 i32)))
        (import "host" "key" (func $key (param i32)))
        (func (export "handle") (param i32 i32) (result i32)
          {ANNOUNCE}
          (loop $l (call $key (i32.const 3000)) (br $l))
          (unreachable)))
      (core instance $host (export "report" (func $report)) (export "key" (func $key)))
      (core instance $guest (instantiate $guest (with "host" (instance $host))))
      (func $handle (type $handle) (canon lift (core func $guest "handle")
        (memory $memory) (realloc (func $realloc)) string-encoding=utf8))
      (instance $handler (export "handler-error" (type $herror)) (export "handle" (func $handle)))
      (export "falcone:host/handler@0.2.0" (instance $handler)))"#
    );
    wat::parse_str(&wat).unwrap_or_else(|error| panic!("{error}\n{wat}"))
}

// --- platform -----------------------------------------------------------------------------

/// The system boundary: artifacts by digest, and bindings that count the calls they see.
#[derive(Default)]
struct World {
    artifacts: Mutex<HashMap<String, Vec<u8>>>,
    artifact_reads: AtomicUsize,
    signature_override:
        Mutex<Option<Option<falcone_serverless_worker::artifact_signature::Evidence>>>,
    signature_rejections: AtomicUsize,
    usage: Mutex<Vec<serde_json::Value>>,
    rejected: Mutex<Vec<serde_json::Value>>,
    /// Operations that reached the platform's bindings.
    host_calls: Arc<AtomicUsize>,
    actions: Arc<Actions>,
    binds: AtomicUsize,
    contexts: Mutex<Vec<Context>>,
    /// The last credential bound, as the platform's binding layer saw it.
    credential: Mutex<Option<String>>,
}

/// What the platform's bindings saw of the guest's first actions (progress reports). A test
/// that needs "the guest ran" waits here, not on a server event that precedes instantiation.
#[derive(Default)]
struct Actions {
    count: AtomicUsize,
    sender: Mutex<Option<mpsc::Sender<()>>>,
    /// When armed, a progress report blocks in the binding until the holder lets go.
    held: Mutex<Option<Arc<Mutex<mpsc::Receiver<()>>>>>,
}

impl Actions {
    /// Blocks every following progress report until the returned sender is dropped.
    fn block(&self) -> mpsc::Sender<()> {
        let (release, held) = mpsc::channel();
        *self.held.lock().unwrap() = Some(Arc::new(Mutex::new(held)));
        release
    }

    fn unblock(&self) {
        *self.held.lock().unwrap() = None;
    }
}

struct Counting(Arc<AtomicUsize>, Arc<Actions>);

impl Bindings for Counting {
    fn call(&self, _: &Context, operation: Operation) -> Result<Reply, HostError> {
        self.0.fetch_add(1, Ordering::AcqRel);
        match operation {
            Operation::Progress { .. } => {
                self.1.count.fetch_add(1, Ordering::AcqRel);
                if let Some(sender) = &*self.1.sender.lock().unwrap() {
                    let _ = sender.send(());
                }
                let held = self.1.held.lock().unwrap().clone();
                if let Some(held) = held {
                    let _ = held.lock().unwrap().recv_timeout(LONG);
                }
                Ok(Reply::Empty)
            }
            _ => Err(HostError::Denied),
        }
    }
}

impl Platform for World {
    fn verify_artifact(&self, revision: &str, digest: &str, raw: &[u8]) -> bool {
        use falcone_serverless_worker::artifact_signature::verify;
        let overrides = self.signature_override.lock().unwrap();
        match &*overrides {
            Some(None) => false,
            Some(Some(evidence)) => verify(&artifact_root(), evidence, revision, digest, raw),
            None => verify(
                &artifact_root(),
                &artifact_evidence(digest),
                revision,
                digest,
                raw,
            ),
        }
    }
    fn component_left(&self, digest: &str) -> bool {
        !self.artifacts.lock().unwrap().contains_key(digest)
    }

    fn artifact_rejected(&self, _: &str, _: &str) {
        self.signature_rejections.fetch_add(1, Ordering::AcqRel);
    }

    fn rejected(&self, refusal: &falcone_serverless_worker::api::Refusal) {
        self.rejected
            .lock()
            .unwrap()
            .push(serde_json::to_value(refusal).unwrap());
    }

    fn usage(&self, fact: &falcone_serverless_worker::server::usage::AttemptUsage) {
        self.usage
            .lock()
            .unwrap()
            .push(serde_json::to_value(fact).unwrap());
    }
    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
        self.artifact_reads.fetch_add(1, Ordering::AcqRel);
        self.artifacts
            .lock()
            .unwrap()
            .get(digest)
            .cloned()
            .ok_or(Unavailable::NotFound)
    }

    fn bind(
        &self,
        context: &Context,
        credential: Secret,
    ) -> Result<Arc<dyn Bindings>, Unavailable> {
        self.binds.fetch_add(1, Ordering::AcqRel);
        self.contexts.lock().unwrap().push(context.clone());
        *self.credential.lock().unwrap() = Some(credential.expose().to_owned());
        Ok(Arc::new(Counting(
            self.host_calls.clone(),
            self.actions.clone(),
        )))
    }
}

impl World {
    fn add(&self, bytes: &[u8]) -> String {
        let digest = format!("sha256:{:x}", Sha256::digest(bytes));
        self.artifacts
            .lock()
            .unwrap()
            .insert(digest.clone(), bytes.to_vec());
        digest
    }
}

// --- harness ------------------------------------------------------------------------------

struct Harness {
    server: Server,
    world: Arc<World>,
    /// The guests' first actions, in order.
    acted: Mutex<mpsc::Receiver<()>>,
    _dir: TempDir,
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::AcqRel);
        let path =
            std::env::temp_dir().join(format!("execute-api-{label}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &TempDir, concurrency: usize) -> ServerConfig {
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let mut config = ServerConfig::new(
        loopback,
        loopback,
        concurrency,
        Ceilings {
            max_memory_bytes: 512 * 1024 * 1024,
            max_wall_clock_ms: 60_000,
        },
        dir.0.join("cache"),
        compiler(),
    );
    config.service_identity = Some(identity::local_policy());
    config
}

/// The trusted compile child. In the restricted pod the suite runs beside the image's own.
fn compiler() -> std::path::PathBuf {
    std::env::var_os("EXECUTE_API_COMPILER")
        .map(Into::into)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_artifact-compile-child").into())
}

impl Harness {
    fn new(concurrency: usize) -> Self {
        Self::with(concurrency, |_| {})
    }

    fn with(concurrency: usize, change: impl FnOnce(&mut ServerConfig)) -> Self {
        let dir = TempDir::new("local");
        let mut config = config(&dir, concurrency);
        change(&mut config);
        let world = Arc::new(World::default());
        let server = Server::start(config, world.clone()).unwrap();
        let (send, receive) = mpsc::channel();
        *world.actions.sender.lock().unwrap() = Some(send);
        Self {
            server,
            world,
            acted: Mutex::new(receive),
            _dir: dir,
        }
    }

    fn cache_dir(&self) -> std::path::PathBuf {
        self._dir.0.join("cache")
    }

    fn execute_addr(&self) -> SocketAddr {
        self.server.execute_addr()
    }

    fn control_addr(&self) -> SocketAddr {
        self.server.control_addr()
    }

    /// Waits for `count` guests to take their first action: a call that reached the
    /// platform's bindings from inside the running guest.
    fn wait_acted(&self, count: usize) {
        let receive = self.acted.lock().unwrap();
        for _ in 0..count {
            receive.recv_timeout(LONG).expect("a guest acted");
        }
    }

    fn run(&self, spec: &Spec) -> Reply2 {
        post(
            self.execute_addr(),
            "/v1/execute",
            spec.request().to_string().as_bytes(),
        )
    }

    fn spawn(self: &Arc<Self>, spec: &Spec) -> std::thread::JoinHandle<Reply2> {
        let harness = self.clone();
        let body = spec.request().to_string();
        std::thread::spawn(move || post(harness.execute_addr(), "/v1/execute", body.as_bytes()))
    }

    fn cancel(&self, activation: &str) -> Reply2 {
        let body = json!({
            "version": "1", "type": "cancel", "activation_id": activation,
            "attempt_id": "att-local-0001", "cancel": {"state": "requested"}
        });
        post(
            self.control_addr(),
            "/v1/cancel",
            body.to_string().as_bytes(),
        )
    }

    /// Runs the artifact once to completion of its compile so later timings measure the guest.
    /// The guest is cancelled as soon as it starts.
    fn warm(self: &Arc<Self>, spec: &Spec) {
        let mut spec = spec.clone();
        // Warm-up needs its own time and host-call budgets so the caller's limits cannot
        // end it before cancellation, including while the cancel client is delayed.
        spec.max_host_calls = 1 << 50;
        spec.timeout_ms = 120_000;
        spec.deadline_secs = 120;
        let handle = self.spawn(&spec);
        {
            let receive = self.acted.lock().unwrap();
            // The request ends first only when it failed before the guest acted.
            while receive.recv_timeout(Duration::from_millis(20)).is_err() {
                if handle.is_finished() {
                    let reply = handle.join().unwrap();
                    panic!(
                        "no guest started: {} {}",
                        reply.status,
                        String::from_utf8_lossy(&reply.body)
                    );
                }
            }
        }
        assert_eq!(self.cancel(&spec.activation).status, 200);
        assert_eq!(handle.join().unwrap().status, 499);
    }
}

// --- tests: the contract ------------------------------------------------------------------

#[test]
fn warm_survives_the_callers_limits_until_cancel() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&guest(
        &["progress"],
        64,
        &[],
        &format!("(loop $again {ANNOUNCE} (br $again)) (unreachable)"),
    ));
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["progress"];
        s.timeout_ms = 1;
        s.deadline_secs = 0;
        s.max_host_calls = 1;
    });
    // Hold warm's first-action receiver to delay its cancel until the guest has
    // demonstrably exceeded the caller's host-call budget.
    let receive = harness.acted.lock().unwrap();
    let warmer = harness.clone();
    let warm = std::thread::spawn(move || warmer.warm(&spec));
    for _ in 0..100 {
        receive
            .recv_timeout(LONG)
            .expect("warm guest keeps calling");
    }
    drop(receive);
    warm.join().unwrap();
}

#[test]
fn a_wasm_execute_returns_the_legacy_envelope_with_the_runtime_identity() {
    let harness = Harness::new(2);
    let digest = harness.world.add(&success());
    for with_base in [false, true] {
        let spec = Spec::new(&digest).with(|s| s.base = with_base);
        let reply = harness.run(&spec);
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let result = reply.json();
        assert_eq!(result["type"], "result");
        assert_eq!(result["status"], "success");
        assert_eq!(
            result["result"],
            json!({"statusCode": 200, "body": {"ok": true}})
        );
        assert_eq!(result["activation_id"], spec.activation);
        let identity = &result["identity"];
        assert_eq!(identity["function_revision"], "rev-local-0001");
        assert_eq!(identity["runtime_mode"], "wasm");
        assert_eq!(identity["artifact_digest"], digest);
        assert_eq!(identity["wasmtime_version"], WORKER_ENGINE);
        assert_eq!(identity["interface_version"], "0.2.0");
        assert_eq!(identity["base_digest"].is_string(), with_base);
    }
    let records = harness.world.usage.lock().unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|record| record["outcome"] == "success"));
    // The first run compiled; the second is served from the cache, and both ran the guest.
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 2);
    // Each artifact is validated once per execution, never twice.
    assert_eq!(
        harness
            .server
            .cache_hooks()
            .validations
            .load(Ordering::Acquire),
        2
    );
}

#[test]
fn an_invalid_handler_result_is_a_500_invalid_handler_result_that_keeps_its_logs() {
    let harness = Harness::new(2);
    // Each is JSON, so it is a handler result, but none is a valid legacy result.
    for text in [
        r#"{"statusCode":600}"#,
        r#"{"statusCode":99,"body":"x"}"#,
        r#"{"statusCode":"200"}"#,
        r#"{"statusCode":200,"headers":{"a":1}}"#,
        r#"{"statusCode":200,"extra":true}"#,
    ] {
        let digest = harness
            .world
            .add(&logging_then_returning("kept log line", 1, text));
        let spec = Spec::new(&digest).with(|s| s.imports = vec!["logging"]);
        let reply = harness.run(&spec);
        assert_eq!(
            code(&reply),
            (
                500,
                "execution_failed".into(),
                "invalid_handler_result".into()
            ),
            "{text}"
        );
        let result = reply.json();
        assert_eq!(result["status"], "failure", "{text}");
        assert_eq!(result["logs"], json!(["info kept log line"]), "{text}");
        assert_eq!(result["class"], "non_retryable", "{text}");
        assert_eq!(
            result["identity"]["wasmtime_version"], WORKER_ENGINE,
            "{text}"
        );
    }
    // A valid result keeps HTTP 200, whatever its own statusCode.
    let digest = harness
        .world
        .add(&logging_then_returning("ok", 1, r#"{"statusCode":201}"#));
    let spec = Spec::new(&digest).with(|s| s.imports = vec!["logging"]);
    let reply = harness.run(&spec);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["result"]["statusCode"], 201);
}

// --- tests: refusal and admission order ---------------------------------------------------

/// Sends only a request line and headers promising `length` body bytes, then reads the answer.
fn post_headers_only(addr: SocketAddr, path: &str, length: usize) -> Reply2 {
    let mut stream = connect(addr);
    let authorization = identity::authorization();
    let head = format!(
        "POST {path} HTTP/1.1\r\nAuthorization: {authorization}\r\nHost: worker\r\nContent-Length: {length}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).unwrap();
    read_reply(stream).expect("a response")
}

#[test]
fn a_non_wasm_request_is_refused_409_and_creates_no_instance_even_when_every_slot_is_busy() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&spin());
    let oci = Spec::new(&digest).with(|s| s.runtime_mode = "oci");
    // With a free slot: refused first, with the result envelope of the pinned projection.
    let reply = harness.run(&oci);
    assert_eq!(
        code(&reply),
        (
            409,
            "runtime_mode_not_supported".into(),
            "runtime_mode_not_wasm".into()
        )
    );
    assert_eq!(reply.json()["identity"]["runtime_mode"], "oci");
    // An image reference (an OCI revision pinning a base) is refused the same way.
    let image = oci.clone().with(|s| s.base = true);
    assert_eq!(harness.run(&image).status, 409);
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    // Occupy the only slot, then repeat with the body fully buffered.
    let running = Spec::blocking(&digest);
    let handle = harness.spawn(&running);
    harness.wait_acted(1);
    assert_eq!(harness.server.running(), 1);
    let reply = harness.run(&oci);
    assert_eq!(
        code(&reply),
        (
            409,
            "runtime_mode_not_supported".into(),
            "runtime_mode_not_wasm".into()
        )
    );
    // A wasm request over capacity is busy, and so is one whose body never arrives: its body
    // is not waited for.
    let busy = harness.run(&Spec::new(&digest));
    assert_eq!(code(&busy), (503, "busy".into(), "at_capacity".into()));
    assert_eq!(busy.json()["retryable"], true);
    let started = Instant::now();
    let reply = post_headers_only(harness.execute_addr(), "/v1/execute", 4096);
    assert_eq!(code(&reply), (503, "busy".into(), "at_capacity".into()));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // No instance was created for any of them.
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        1
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 1);
    assert_eq!(harness.cancel(&running.activation).status, 200);
    assert_eq!(handle.join().unwrap().status, 499);
}

#[test]
fn a_malformed_message_and_a_wrong_engine_are_refused_before_anything_runs() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&success());
    let reply = post(
        harness.execute_addr(),
        "/v1/execute",
        b"{\"version\":\"1\"}",
    );
    assert_eq!(
        code(&reply),
        (400, "invalid_request".into(), "malformed_message".into())
    );
    let engine = Spec::new(&digest).with(|s| s.engine = "1.0.0");
    assert_eq!(
        code(&harness.run(&engine)),
        (
            400,
            "invalid_request".into(),
            "engine_version_mismatch".into()
        )
    );
    let mut request = Spec::new(&digest).request();
    request["params"]["__ow_body"] = json!("x".repeat(1_048_577));
    let reply = post(
        harness.execute_addr(),
        "/v1/execute",
        request.to_string().as_bytes(),
    );
    assert_eq!(
        code(&reply),
        (413, "request_too_large".into(), "body_too_large".into())
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        0
    );
}

// --- tests: declared imports --------------------------------------------------------------

#[test]
fn an_import_the_projection_does_not_declare_or_the_worker_does_not_allow_is_422_before_any_guest_runs()
 {
    let harness = Harness::new(1);
    let both = harness.world.add(&guest(
        &["logging", "progress"],
        64,
        &[(1024, OK_JSON)],
        &ret(OK_JSON.len()),
    ));
    let none = harness.world.add(&guest(
        &["logging"],
        64,
        &[(1024, OK_JSON)],
        &ret(OK_JSON.len()),
    ));
    let other = harness.world.add(&guest(
        &["other"],
        64,
        &[(1024, OK_JSON)],
        &ret(OK_JSON.len()),
    ));
    let undeclared = (
        422,
        "undeclared_import".to_owned(),
        "import_not_declared".to_owned(),
    );
    // An undeclared Falcone interface with `imports: []`.
    assert_eq!(code(&harness.run(&Spec::new(&none))), undeclared);
    assert!(
        harness.world.usage.lock().unwrap().last().unwrap()["load_duration_ns"]
            .as_u64()
            .is_some()
    );
    // An undeclared interface beside a non-empty list.
    let partial = Spec::new(&both).with(|s| s.imports = vec!["logging"]);
    assert_eq!(code(&harness.run(&partial)), undeclared);
    // A declared interface that is not in ALLOWED_IMPORTS.
    let declared_other = Spec::new(&other).with(|s| s.imports = vec!["other"]);
    assert_eq!(code(&harness.run(&declared_other)), undeclared);
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        0
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    // Every import declared.
    let all = Spec::new(&both).with(|s| s.imports = vec!["logging", "progress"]);
    assert_eq!(harness.run(&all).status, 200);
    let declared = Spec::new(&none).with(|s| s.imports = vec!["logging"]);
    assert_eq!(harness.run(&declared).status, 200);
}

// --- tests: the credential and logs -------------------------------------------------------

/// Whether `line` contains eight consecutive characters of `secret`, or all of it when shorter.
fn leaks(line: &str, secret: &str) -> bool {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() < 8 {
        return line.contains(secret);
    }
    chars
        .windows(8)
        .any(|window| line.contains(&window.iter().collect::<String>()))
}

#[test]
fn the_credential_never_reaches_guest_visible_output_or_logs_including_across_the_cut() {
    let harness = Harness::new(2);
    let long = "L0ngS3cr3t".repeat(900);
    let crossing = "cr0ss1ng-s3cret-v4lue";
    let at_cut = "3nds-at-th3-cut!!";
    let short = "sh0rt1";
    let secrets = [long.as_str(), crossing, at_cut, short];
    let canaries = [
        "issuer-credential-canary",
        "audience-credential-canary",
        "tenant-credential-canary",
        "workspace-credential-canary",
        "pool-credential-canary",
    ];
    let cut = 8192;
    let messages = [
        // A secret longer than the capture limit, logged as one message.
        format!("start {long} end"),
        // A secret that crosses the cut point.
        format!("{}{crossing} after", "a".repeat(cut - 7)),
        // A secret that ends exactly at the cut.
        format!("{}{at_cut}", "b".repeat(cut - at_cut.len())),
        // Several secrets on one line, only some of which fit before the cut.
        format!("{}{short} {at_cut} {crossing} {long}", "c".repeat(cut - 20)),
        // The credential claims themselves.
        format!("{} {} {}", canaries[0], canaries[2], short),
    ];
    for (index, message) in messages.iter().enumerate() {
        let digest = harness.world.add(&logging(message, 1));
        let spec = Spec::new(&digest).with(|s| {
            s.imports = vec!["logging"];
            s.secrets = secrets.iter().map(|secret| (*secret).to_owned()).collect();
        });
        let reply = harness.run(&spec);
        assert_eq!(
            reply.status,
            200,
            "{index}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        let result = reply.json();
        let logs: Vec<String> = serde_json::from_value(result["logs"].clone()).unwrap();
        assert!(!logs.is_empty(), "{index}");
        for line in &logs {
            assert!(line.chars().count() <= cut, "{index}");
            for secret in secrets.iter().chain(canaries.iter()) {
                assert!(
                    !leaks(line, secret),
                    "{index}: output holds part of a secret"
                );
            }
        }
        // Nothing else of the response carries it either.
        let text = String::from_utf8_lossy(&reply.body);
        for secret in canaries.iter().chain([crossing, at_cut].iter()) {
            assert!(!text.contains(secret), "{index}");
        }
    }
    // The credential lives in the host binding layer: the platform's bindings saw it, and no
    // guest-visible host context carries it.
    let held = harness.world.credential.lock().unwrap().clone().unwrap();
    assert!(held.contains("tenant-credential-canary"));
    // What the guest can read of the host context is the invocation identity only.
    for context in harness.world.contexts.lock().unwrap().iter() {
        let visible = [
            &context.invocation_key,
            &context.attempt_id,
            &context.idempotency_key,
        ];
        assert!(visible.iter().all(|value| !value.contains("canary")));
    }
}

/// Every credential claim, and a secret that the revision's grants carry as a host scope.
const CLAIM_CANARIES: [&str; 5] = [
    "issuer-credential-canary",
    "audience-credential-canary",
    "tenant-credential-canary",
    "workspace-credential-canary",
    "pool-credential-canary",
];
const SCOPE_SECRET: &str = "cr0ss1ng-s3cret-v4lue";

#[test]
fn a_guest_scanning_its_own_memory_finds_no_credential_material_but_does_find_what_the_host_wrote()
{
    let harness = Harness::new(2);
    let mut secrets = CLAIM_CANARIES.to_vec();
    secrets.push(SCOPE_SECRET);
    // The positive controls: the params and the invocation key are what the host writes into
    // a guest's memory, so a scan that cannot see them proves nothing about absence.
    let digest = harness
        .world
        .add(&memory_probe(&secrets, &["/v1/local", "inv-local-0001"]));
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["context"];
        s.secrets = vec![SCOPE_SECRET.to_owned()];
    });
    let reply = harness.run(&spec);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(probe_report(&reply.json()), (0, 2));
    // The platform's binding layer did receive the credential: the guest saw none of it.
    let held = harness.world.credential.lock().unwrap().clone().unwrap();
    assert!(CLAIM_CANARIES.iter().all(|canary| held.contains(canary)));
    // The probe itself detects material that is in its memory: it finds a needle that the
    // host put there, in a second guest that searches for the invocation key as a "secret".
    let detecting = harness
        .world
        .add(&memory_probe(&["inv-local-0001"], &["/v1/local"]));
    let spec = Spec::new(&detecting).with(|s| s.imports = vec!["context"]);
    assert_eq!(probe_report(&harness.run(&spec).json()), (1, 1));
}

#[test]
fn guest_access_to_the_environment_or_a_file_is_refused_by_name_before_any_guest_runs() {
    let harness = Harness::new(2);
    for prohibited in ["wasi-environment", "wasi-preopens", "wasi-filesystem"] {
        let digest = harness.world.add(&guest(
            &[prohibited],
            64,
            &[(1024, OK_JSON)],
            &ret(OK_JSON.len()),
        ));
        let refused = (
            422,
            "undeclared_import".to_owned(),
            "import_not_declared".to_owned(),
        );
        // Not declared by the revision, and declared by it: the worker's own list decides.
        assert_eq!(
            code(&harness.run(&Spec::new(&digest))),
            refused,
            "{prohibited}"
        );
        let declared = Spec::new(&digest).with(|s| s.imports = vec![prohibited]);
        assert_eq!(code(&harness.run(&declared)), refused, "{prohibited}");
    }
    // A component that exports anything beside the handler is refused as well.
    let extra = harness.world.add(&guest_with(
        &[],
        64,
        &[(1024, OK_JSON)],
        "",
        r#"(export "wasi:cli/run@0.2.6" (instance $handler))"#,
        &ret(OK_JSON.len()),
    ));
    let (status, failure, reason) = code(&harness.run(&Spec::new(&extra)));
    assert_eq!(
        (status, failure.as_str(), reason.as_str()),
        (500, "execution_failed", "artifact_rejected")
    );
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        0
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    assert_eq!(harness.world.host_calls.load(Ordering::Acquire), 0);
}

#[test]
fn over_budget_redaction_fails_closed_to_a_single_marker_line() {
    let harness = Harness::new(1);
    // 600 maximum-length lines are 4.9 M characters: more than one execution may scan.
    let message = "z".repeat(8192);
    let digest = harness.world.add(&logging(&message, 600));
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["logging"];
        s.max_host_calls = 2000;
    });
    let reply = harness.run(&spec);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()["logs"], json!(["<redacted>"]));
}

/// `length` ASCII characters in which every eight-character window is distinct in practice: a
/// 64-bit generator over the 62 letters and digits.
fn pseudo_random_claim(length: usize, seed: u64) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = seed;
    (0..length)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ALPHABET[((state >> 33) % 62) as usize] as char
        })
        .collect()
}

#[test]
fn oversized_credential_claims_fail_closed_to_exactly_the_marker_within_a_bound_and_release_the_slot()
 {
    let harness = Harness::new(1);
    let message = "q".repeat(8192);
    let digest = harness.world.add(&logging(&message, 1000));
    // Two 1,000,000-character claims are 2 M distinct windows: past the 2^20 cap, and about
    // 4 MB of request once the projection repeats them.
    let secrets = vec![
        pseudo_random_claim(1_000_000, 1),
        pseudo_random_claim(1_000_000, 2),
    ];
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["logging"];
        s.max_host_calls = 2000;
        s.secrets = secrets;
    });
    let started = Instant::now();
    let reply = harness.run(&spec);
    let elapsed = started.elapsed();
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    // Fail closed: no line of the thousand reaches the result, only the marker.
    assert_eq!(reply.json()["logs"], json!(["<redacted>"]));
    // The whole request, parse and compile included, is bounded; a debug build gets more room.
    let bound = if cfg!(debug_assertions) { 60 } else { 5 };
    assert!(elapsed < Duration::from_secs(bound), "{elapsed:?}");
    // The slot is released, and the next request is admitted.
    assert!(harness.server.wait_running(0, BUDGET).is_some());
    let ok = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&ok)).status, 200);
}

#[test]
fn a_cancel_during_matcher_construction_releases_the_slot_within_the_budget() {
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&success());
    // A valid credential with a large claim: building its matcher is real work.
    let spec = Spec::new(&digest).with(|s| s.secrets = vec![pseudo_random_claim(1_000_000, 3)]);
    let (reached_tx, reached) = mpsc::channel();
    let reached_tx = Mutex::new(reached_tx);
    let first = std::sync::atomic::AtomicBool::new(true);
    // The server's own event: the build asked for its first claim. It is held there until the
    // execution's cancel flag is set, so the cancel arrives while the matcher is being built.
    harness.server.hooks().on_build(move |cancelled| {
        if first.swap(false, Ordering::AcqRel) {
            let _ = reached_tx.lock().unwrap().send(());
            let limit = Instant::now() + LONG;
            while !cancelled.load(Ordering::Acquire) && Instant::now() < limit {
                std::thread::yield_now();
            }
        }
    });
    let guests = harness
        .server
        .hooks()
        .guests_started
        .load(Ordering::Acquire);
    let pending = harness.spawn(&spec);
    reached
        .recv_timeout(LONG)
        .expect("the matcher build was reached");
    let sent = Instant::now();
    let answer = harness.cancel(&spec.activation);
    assert_eq!(answer.status, 200);
    assert_eq!(answer.json()["cancel"]["state"], "acknowledged");
    assert!(
        harness
            .server
            .wait_running(0, BUDGET.saturating_sub(sent.elapsed()))
            .is_some(),
        "the slot was held while the matcher was being built"
    );
    assert!(sent.elapsed() < BUDGET, "{:?}", sent.elapsed());
    let reply = pending.join().unwrap();
    assert_eq!(
        code(&reply),
        (499, "cancelled".into(), "cancel_requested".into()),
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    // An interrupted build fails closed: only the marker, never text.
    assert_eq!(reply.json()["logs"], json!(["<redacted>"]));
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        guests
    );
    // The next execute is admitted.
    let ok = harness
        .world
        .add(&guest(&[], 64, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    assert_eq!(harness.run(&Spec::new(&ok)).status, 200);
}

// --- tests: saturation, control and cancel ------------------------------------------------

fn stalled(addr: SocketAddr, bytes: &[u8]) -> TcpStream {
    let mut stream = connect(addr);
    stream.write_all(bytes).unwrap();
    stream
}

#[test]
fn with_every_execution_running_and_the_execute_listener_saturated_a_cancel_still_takes_effect() {
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&spin());
    let (first, second) = (Spec::blocking(&digest), Spec::blocking(&digest));
    let (a, b) = (harness.spawn(&first), harness.spawn(&second));
    harness.wait_acted(2);
    // 2 running + 4 in admission is the execute listener's whole limit; fill the rest with
    // stalled connections: some mid-header, some with headers promising a body.
    let mut held = Vec::new();
    for index in 0..4 {
        held.push(if index % 2 == 0 {
            stalled(harness.execute_addr(), b"POST /v1/exec")
        } else {
            stalled(
                harness.execute_addr(),
                b"POST /v1/execute HTTP/1.1\r\nContent-Length: 4096\r\n",
            )
        });
    }
    assert!(harness.server.wait_connections((6, 0), LONG));
    // A further execute is busy, at once.
    let reply = harness.run(&Spec::new(&digest));
    assert_eq!(code(&reply), (503, "busy".into(), "at_capacity".into()));
    // The cancel on the control listener is accepted and takes effect within the budget.
    let started = Instant::now();
    let answer = harness.cancel(&first.activation);
    assert_eq!(answer.status, 200);
    assert_eq!(answer.json()["cancel"]["state"], "acknowledged");
    assert_eq!(
        code(&a.join().unwrap()),
        (499, "cancelled".into(), "cancel_requested".into())
    );
    // The slot is free again within the budget, counted from before the cancel was sent.
    assert!(harness.server.wait_running(1, BUDGET).is_some());
    assert!(started.elapsed() < BUDGET, "{:?}", started.elapsed());
    // The other execution is untouched until it is cancelled in its turn.
    assert_eq!(harness.cancel(&second.activation).status, 200);
    assert_eq!(b.join().unwrap().status, 499);
    drop(held);
}

#[test]
fn a_duplicate_of_a_running_attempt_past_its_deadline_is_a_timeout_not_busy() {
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&spin());
    let running = Spec::blocking(&digest);
    let first = harness.spawn(&running);
    harness.wait_acted(1);
    // The same activation and attempt, with a request deadline that has already passed.
    let expired = running.clone().with(|s| s.deadline_secs = -5);
    let reply = harness.run(&expired);
    assert_eq!(
        code(&reply),
        (504, "timeout".into(), "deadline_exceeded".into())
    );
    // Before its deadline the same duplicate is refused as busy, and the first is untouched.
    let live = running.clone();
    assert_eq!(
        code(&harness.run(&live)),
        (503, "busy".into(), "at_capacity".into())
    );
    assert_eq!(harness.cancel(&running.activation).status, 200);
    assert_eq!(first.join().unwrap().status, 499);
}

#[test]
fn each_listener_refuses_the_others_operations_and_unknown_paths() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&success());
    let not_found = |reply: Reply2| {
        (
            reply.status,
            reply.json()["code"].as_str().unwrap().to_owned(),
        )
    };
    let execute = Spec::new(&digest).request().to_string();
    let cancel = json!({
        "version": "1", "type": "cancel", "activation_id": "act-x-0001",
        "attempt_id": "att-x-0001", "cancel": {"state": "requested"}
    })
    .to_string();
    assert_eq!(
        not_found(post(
            harness.control_addr(),
            "/v1/execute",
            execute.as_bytes()
        )),
        (404, "not_found".into())
    );
    assert_eq!(
        not_found(post(
            harness.execute_addr(),
            "/v1/cancel",
            cancel.as_bytes()
        )),
        (404, "not_found".into())
    );
    assert_eq!(
        not_found(post(
            harness.execute_addr(),
            "/v1/update",
            cancel.as_bytes()
        )),
        (404, "not_found".into())
    );
    assert_eq!(
        not_found(post(harness.execute_addr(), "/nothing", b"{}")),
        (404, "not_found".into())
    );
    assert_eq!(
        not_found(post(harness.control_addr(), "/nothing", b"{}")),
        (404, "not_found".into())
    );
    // A cancel for an attempt that is not running is a 404 of its own reason.
    let unknown = post(harness.control_addr(), "/v1/cancel", cancel.as_bytes());
    assert_eq!(
        code(&unknown),
        (404, "not_found".into(), "unknown_execution".into())
    );
    // Execute still works on its own listener.
    assert_eq!(
        post(harness.execute_addr(), "/v1/execute", execute.as_bytes()).status,
        200
    );
}

#[test]
fn stalled_control_connections_leave_executions_alone_and_the_listener_recovers() {
    let harness = Arc::new(Harness::with(1, |config| {
        config.control_deadlines = Deadlines {
            header: Duration::from_millis(600),
            body: Duration::from_millis(600),
            idle: Duration::from_millis(300),
            response: Duration::from_millis(600),
        };
    }));
    let digest = harness.world.add(&spin());
    let spec = Spec::blocking(&digest);
    let handle = harness.spawn(&spec);
    harness.wait_acted(1);
    let held: Vec<_> = (0..16)
        .map(|_| stalled(harness.control_addr(), b"POST /v1/can"))
        .collect();
    assert!(harness.server.wait_connections((1, 16), LONG));
    // The control listener is full; the running execution is not affected by it.
    assert_eq!(harness.server.running(), 1);
    let refused = harness.cancel(&spec.activation);
    assert_eq!(code(&refused), (503, "busy".into(), "at_capacity".into()));
    assert_eq!(harness.server.running(), 1);
    // After the control deadlines the stalled connections are closed and cancel works again.
    assert!(harness.server.wait_connections((1, 0), LONG));
    assert_eq!(harness.cancel(&spec.activation).status, 200);
    assert_eq!(handle.join().unwrap().status, 499);
    drop(held);
}

#[test]
fn updates_are_denied_by_service_identity_v2() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&spin());
    let spec = Spec::blocking(&digest);
    let handle = harness.spawn(&spec);
    harness.wait_acted(1);
    let update = |sequence: u64| {
        let body = json!({
            "version": "1", "type": "update", "activation_id": spec.activation,
            "attempt_id": "att-local-0001", "sequence": sequence, "update": {"kind": "heartbeat"}
        });
        post(
            harness.control_addr(),
            "/v1/update",
            body.to_string().as_bytes(),
        )
    };
    for sequence in [2, 2, 1, 3] {
        assert_eq!(update(sequence).status, 401);
    }
    assert_eq!(harness.cancel(&spec.activation).status, 200);
    assert_eq!(handle.join().unwrap().status, 499);
}

// --- tests: timeout selection and budgets -------------------------------------------------

/// A blocking guest runs without a cancel and ends at the shortest limit.
fn timed(harness: &Arc<Harness>, spec: &Spec, shortest: Duration) {
    let before = harness.world.actions.count.load(Ordering::Acquire);
    let started = Instant::now();
    let reply = harness.run(spec);
    let elapsed = started.elapsed();
    assert_eq!(
        code(&reply),
        (504, "timeout".into(), "deadline_exceeded".into())
    );
    let result = reply.json();
    assert_eq!(result["type"], "result");
    assert_eq!(result["activation_id"], spec.activation);
    assert_eq!(result["identity"]["wasmtime_version"], WORKER_ENGINE);
    assert_eq!(result["class"], "retryable");
    // The guest ran (its own first action reached the bindings), and the execution ended at
    // the shortest limit, within the budget.
    assert_eq!(
        harness.world.actions.count.load(Ordering::Acquire),
        before + 1
    );
    assert!(
        elapsed >= shortest.saturating_sub(Duration::from_millis(50)),
        "{elapsed:?} < {shortest:?}"
    );
    assert!(
        elapsed < shortest + BUDGET,
        "{elapsed:?} >= {shortest:?} + budget"
    );
    // Capacity is recovered: the next execute is admitted.
    assert!(harness.server.wait_running(0, BUDGET).is_some());
}

#[test]
fn the_shortest_of_the_request_the_projection_and_the_worker_limit_wins() {
    let harness = Arc::new(Harness::with(1, |config| {
        config.ceilings.max_wall_clock_ms = 2500
    }));
    let digest = harness.world.add(&spin());
    harness.warm(&Spec::blocking(&digest));
    // The request's own deadline is the shortest (whole seconds: between 1 and 2 s away).
    let request = Spec::blocking(&digest).with(|s| s.deadline_secs = 2);
    let started = Instant::now();
    let reply = harness.run(&request);
    let elapsed = started.elapsed();
    assert_eq!(
        code(&reply),
        (504, "timeout".into(), "deadline_exceeded".into())
    );
    assert!(
        elapsed > Duration::from_millis(900) && elapsed < Duration::from_secs(2) + BUDGET,
        "{elapsed:?}"
    );
    // The projection's limit is the shortest.
    timed(
        &harness,
        &Spec::blocking(&digest).with(|s| s.timeout_ms = 700),
        Duration::from_millis(700),
    );
    // The worker's wall-clock limit is the shortest of all.
    timed(
        &harness,
        &Spec::blocking(&digest).with(|s| s.timeout_ms = 20_000),
        Duration::from_millis(2500),
    );
    let ok = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&ok)).status, 200);
}

#[test]
fn a_host_call_after_the_deadline_ends_the_execution_as_a_timeout() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&calling());
    harness.warm(&Spec::new(&digest).with(|s| s.imports = vec!["context", "progress"]));
    timed(
        &harness,
        &Spec::new(&digest).with(|s| {
            s.imports = vec!["context", "progress"];
            s.timeout_ms = 600;
            s.max_host_calls = 1 << 50;
        }),
        Duration::from_millis(600),
    );
}

/// A guest that makes two progress reports one after the other. A report that the host cuts
/// off hands control back to the guest, which then makes the second.
fn two_reports() -> Vec<u8> {
    guest(
        &["progress"],
        64,
        &[(1024, OK_JSON)],
        &format!("{ANNOUNCE} {ANNOUNCE} {}", ret(OK_JSON.len())),
    )
}

#[test]
fn a_host_call_entered_after_until_through_the_linked_interface_never_reaches_the_host() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&two_reports());
    // One call fits the budget, so the second would also exceed it.
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["progress"];
        s.timeout_ms = 1000;
        s.max_host_calls = 1;
    });
    // Control: with the binding answering at once, the guest does make its second call, which
    // the budget refuses before it reaches the host. The host saw exactly the first.
    let before = harness.world.host_calls.load(Ordering::Acquire);
    let reply = harness.run(&spec);
    assert_eq!(
        code(&reply),
        (
            500,
            "execution_failed".into(),
            "host_call_budget_exceeded".into()
        )
    );
    assert_eq!(harness.world.host_calls.load(Ordering::Acquire) - before, 1);
    // Late: the first call blocks in the binding until `until` cuts it off and returns control
    // to the guest, so the guest's second call is entered after `until` by construction.
    let release = harness.world.actions.block();
    let before = harness.world.host_calls.load(Ordering::Acquire);
    let started = Instant::now();
    let reply = harness.run(&Spec::new(&digest).with(|s| {
        s.imports = vec!["progress"];
        s.timeout_ms = 1000;
        s.max_host_calls = 1;
    }));
    let elapsed = started.elapsed();
    harness.world.actions.unblock();
    drop(release);
    // The deadline outranks the exhausted budget, and the host saw only the first call.
    assert_eq!(
        code(&reply),
        (504, "timeout".into(), "deadline_exceeded".into()),
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(harness.world.host_calls.load(Ordering::Acquire) - before, 1);
    assert!(
        elapsed < Duration::from_millis(1000) + BUDGET,
        "{elapsed:?}"
    );
    assert!(harness.server.wait_running(0, BUDGET).is_some());
}

#[test]
fn memory_fuel_and_host_call_budgets_end_the_execution_with_their_own_reason() {
    let harness = Arc::new(Harness::with(1, |config| {
        config.ceilings.max_memory_bytes = 64 * 1024 * 1024
    }));
    let ok = harness.world.add(&success());
    let failed = |reason: &str| (500, "execution_failed".to_owned(), reason.to_owned());
    // Memory: the 4 MiB fixture fails at 1 MiB and passes with enough.
    let small = Spec::new(&ok).with(|s| s.memory_bytes = 1024 * 1024);
    let reply = harness.run(&small);
    assert_eq!(code(&reply), failed("memory_budget_exceeded"));
    assert_eq!(reply.json()["result"]["retryable"], false);
    assert_eq!(
        harness
            .run(&Spec::new(&ok).with(|s| s.memory_bytes = 8 * 1024 * 1024))
            .status,
        200
    );
    // Fuel: a small budget stops a looping guest well before `timeout_ms`.
    let looping = harness.world.add(&spin());
    let started = Instant::now();
    let reply = harness.run(&Spec::blocking(&looping).with(|s| s.fuel = 100_000));
    assert_eq!(code(&reply), failed("fuel_exhausted"));
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    // Host calls: N+1 calls make `host_call_budget_exceeded`, and the host saw exactly N.
    let reports = harness.world.add(&reporting(4));
    let before = harness.world.host_calls.load(Ordering::Acquire);
    let reply = harness.run(&Spec::new(&reports).with(|s| {
        s.imports = vec!["progress"];
        s.max_host_calls = 3;
    }));
    assert_eq!(code(&reply), failed("host_call_budget_exceeded"));
    assert_eq!(harness.world.host_calls.load(Ordering::Acquire) - before, 3);
    // Sufficient budgets pass.
    let reply = harness.run(&Spec::new(&reports).with(|s| {
        s.imports = vec!["progress"];
        s.max_host_calls = 4;
    }));
    assert_eq!(reply.status, 200);
    // A memory budget above the worker's ceiling is refused before compile or instantiate.
    let fresh = harness
        .world
        .add(&guest(&[], 1, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    let binds = harness.world.binds.load(Ordering::Acquire);
    let validations = harness
        .server
        .cache_hooks()
        .validations
        .load(Ordering::Acquire);
    let above = Spec::new(&fresh).with(|s| s.memory_bytes = 128 * 1024 * 1024);
    assert_eq!(
        code(&harness.run(&above)),
        (
            400,
            "invalid_request".into(),
            "budget_above_worker_ceiling".into()
        )
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), binds);
    assert_eq!(
        harness
            .server
            .cache_hooks()
            .validations
            .load(Ordering::Acquire),
        validations
    );
}

// --- tests: a host call blocked across the deadline or a cancel --------------------------

#[test]
fn a_progress_call_blocked_across_until_is_a_retryable_504_timeout() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&spin());
    harness.warm(&Spec::blocking(&digest));
    // From now on the binding blocks on its first report until the test lets go.
    let release = harness.world.actions.block();
    let spec = Spec::blocking(&digest).with(|s| s.timeout_ms = 1000);
    let started = Instant::now();
    let pending = harness.spawn(&spec);
    // The guest's first action reached the binding, and the binding does not return.
    harness.wait_acted(1);
    let reply = pending.join().unwrap();
    assert_eq!(
        code(&reply),
        (504, "timeout".into(), "deadline_exceeded".into()),
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()["class"], "retryable");
    assert!(
        started.elapsed() < Duration::from_millis(1000) + BUDGET,
        "{:?}",
        started.elapsed()
    );
    assert!(harness.server.wait_running(0, BUDGET).is_some());
    harness.world.actions.unblock();
    drop(release);
    // The slot is free: the next execute is admitted.
    let ok = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&ok)).status, 200);
}

#[test]
fn a_cancel_during_a_blocked_progress_call_is_a_499_cancelled_that_stays_uncertain() {
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&spin());
    harness.warm(&Spec::blocking(&digest));
    let release = harness.world.actions.block();
    let spec = Spec::blocking(&digest);
    let pending = harness.spawn(&spec);
    harness.wait_acted(1);
    let sent = Instant::now();
    let answer = harness.cancel(&spec.activation);
    assert_eq!(answer.status, 200);
    assert!(
        harness
            .server
            .wait_running(0, BUDGET.saturating_sub(sent.elapsed()))
            .is_some()
    );
    assert!(sent.elapsed() < BUDGET, "{:?}", sent.elapsed());
    let reply = pending.join().unwrap();
    assert_eq!(
        code(&reply),
        (499, "cancelled".into(), "cancel_requested".into()),
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()["class"], "uncertain");
    assert_eq!(
        harness.world.usage.lock().unwrap().last().unwrap()["outcome"],
        "cancelled"
    );
    harness.world.actions.unblock();
    drop(release);
}

// --- tests: stalled steps under the deadline and cancellation -----------------------------

/// Stalls the first arrival at a stage, tells the test it got there, and lets go when the
/// gate is dropped.
struct Gate {
    reached: mpsc::Receiver<()>,
    _release: mpsc::Sender<()>,
}

#[derive(Clone, Copy, Debug)]
enum Stall {
    Setup,
    Validate,
    Read,
    Compile,
    Publish,
}

fn install(harness: &Harness, stall: Stall) -> Gate {
    install_n(harness, stall, 1)
}

/// Every arrival announces itself before waiting, so several steps can be held together.
fn install_n(harness: &Harness, stall: Stall, count: usize) -> Gate {
    use falcone_serverless_worker::cache::hooks::Stage;
    let (reached_tx, reached) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let release_rx = Mutex::new(release_rx);
    let remaining = AtomicUsize::new(count);
    let stop = move || {
        if remaining
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok()
        {
            let _ = reached_tx.lock().unwrap().send(());
            let _ = release_rx.lock().unwrap().recv_timeout(LONG);
        }
    };
    match stall {
        Stall::Setup => harness.server.hooks().on_setup(stop),
        other => {
            let at = match other {
                Stall::Validate => Stage::Validate,
                Stall::Read => Stage::Read,
                Stall::Compile => Stage::Compile,
                _ => Stage::Publish,
            };
            harness.server.cache_hooks().set(move |stage| {
                if stage == at {
                    stop();
                }
            });
        }
    }
    Gate {
        reached,
        _release: release,
    }
}

#[derive(Clone, Copy, Debug)]
enum Leave {
    /// `until` passes: the request's `timeout_ms`.
    Timeout(u64),
    Cancel,
}

fn wait_for_abandoned_steps(harness: &Harness) {
    let limit = Instant::now() + LONG;
    while harness.server.abandoned_running() > 0 {
        assert!(Instant::now() < limit, "an abandoned step never ended");
        std::thread::yield_now();
    }
}

fn concurrent_stalled_steps(concurrency: usize, already_abandoned: usize) {
    let harness = Arc::new(Harness::new(concurrency));
    let digest = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
    let limit = concurrency.max(4);
    let gate = install_n(&harness, Stall::Setup, limit + concurrency);
    for retained in 1..=already_abandoned {
        let spec = Spec::new(&digest);
        let pending = harness.spawn(&spec);
        gate.reached.recv_timeout(LONG).unwrap();
        assert_eq!(harness.cancel(&spec.activation).status, 200);
        assert_eq!(pending.join().unwrap().status, 499);
        assert_eq!(harness.server.abandoned_running(), retained);
    }

    // Start the requests together. Each either reaches the setup gate or returns busy;
    // waiting for both outcomes also reproduces the old over-admission without a sleep.
    let barrier = Arc::new(std::sync::Barrier::new(concurrency + 1));
    let mut pending = Vec::new();
    let mut specs = Vec::new();
    for _ in 0..concurrency {
        let spec = Spec::new(&digest);
        let run = spec.clone();
        let harness = harness.clone();
        let barrier = barrier.clone();
        specs.push(spec);
        pending.push(std::thread::spawn(move || {
            barrier.wait();
            harness.run(&run)
        }));
    }
    barrier.wait();
    let until = Instant::now() + LONG;
    let mut started = 0;
    loop {
        while gate.reached.try_recv().is_ok() {
            started += 1;
        }
        let refused = pending.iter().filter(|p| p.is_finished()).count();
        if started + refused == concurrency {
            break;
        }
        assert!(
            Instant::now() < until,
            "a request neither stalled nor ended"
        );
        std::thread::yield_now();
    }
    let in_flight = harness.server.abandoned_running();
    let running = harness.server.running();

    let cancel_barrier = std::sync::Barrier::new(concurrency);
    let cancels = std::thread::scope(|scope| {
        let cancels: Vec<_> = specs
            .iter()
            .map(|spec| {
                let barrier = &cancel_barrier;
                let harness = &harness;
                scope.spawn(move || {
                    barrier.wait();
                    harness.cancel(&spec.activation).status
                })
            })
            .collect();
        cancels
            .into_iter()
            .map(|p| p.join().unwrap())
            .collect::<Vec<_>>()
    });
    let replies: Vec<_> = pending.into_iter().map(|p| p.join().unwrap()).collect();
    let retained = harness.server.abandoned_running();
    let peak = harness.server.supervised_steps_peak();
    // Save the verdicts until the gates are dropped, even when reproducing an overshoot.
    let busy = harness.run(&Spec::new(&digest));
    let slots_after_busy = harness.server.running();
    drop(gate);
    wait_for_abandoned_steps(&harness);
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);

    assert_eq!(started, limit - already_abandoned);
    assert_eq!(running, started, "refused requests hold no execution slot");
    assert_eq!(in_flight, limit);
    assert_eq!(retained, limit);
    assert_eq!(peak, limit);
    assert_eq!(slots_after_busy, 0);
    assert_eq!(code(&busy), (503, "busy".into(), "at_capacity".into()));
    for (reply, cancel) in replies.iter().zip(cancels) {
        match reply.status {
            499 => assert_eq!(cancel, 200),
            503 => {
                assert_eq!(code(reply), (503, "busy".into(), "at_capacity".into()));
                assert_eq!(cancel, 404);
            }
            status => panic!("unexpected stalled execute status {status}"),
        }
    }
    assert_eq!(replies.iter().filter(|r| r.status == 499).count(), started);
}

#[test]
fn concurrent_cancels_with_three_abandoned_steps_keep_the_limit_of_four() {
    concurrent_stalled_steps(2, 3);
}

#[test]
fn concurrent_cancels_at_higher_concurrency_keep_the_supervised_step_limit() {
    concurrent_stalled_steps(6, 0);
    concurrent_stalled_steps(6, 3);
}

fn cache_entries(harness: &Harness) -> Vec<String> {
    std::fs::read_dir(harness.cache_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn stalled_step(stall: Stall, leave: Leave) {
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&success());
    let mut spec = Spec::new(&digest);
    if matches!(stall, Stall::Setup) {
        // Setup follows the cache: warm it so the stall is the only slow step.
        assert_eq!(harness.run(&spec).status, 200);
        spec = Spec::new(&digest);
    }
    if let Leave::Timeout(ms) = leave {
        spec.timeout_ms = ms;
    }
    let guests = harness
        .server
        .hooks()
        .guests_started
        .load(Ordering::Acquire);
    let binds = harness.world.binds.load(Ordering::Acquire);
    let gate = install(&harness, stall);
    let started = Instant::now();
    let pending = harness.spawn(&spec);
    // The stage was reached: the test proceeds on the server's own event.
    gate.reached
        .recv_timeout(LONG)
        .expect("the stage was reached");
    let (status, name) = match leave {
        Leave::Timeout(ms) => {
            let released = harness
                .server
                .wait_running(0, Duration::from_millis(ms) + BUDGET)
                .unwrap_or_else(|| panic!("{stall:?}: the slot was held past until + budget"));
            assert!(
                started.elapsed() <= Duration::from_millis(ms) + BUDGET,
                "{stall:?}: {released:?}"
            );
            (504, "timeout")
        }
        Leave::Cancel => {
            // The clock starts before the cancel is sent and stops when the slot is free.
            let sent = Instant::now();
            let answer = harness.cancel(&spec.activation);
            assert_eq!(answer.status, 200, "{stall:?}");
            assert_eq!(
                answer.json()["cancel"]["state"],
                "acknowledged",
                "{stall:?}"
            );
            assert!(
                harness
                    .server
                    .wait_running(0, BUDGET.saturating_sub(sent.elapsed()))
                    .is_some(),
                "{stall:?}: slot held"
            );
            assert!(sent.elapsed() < BUDGET, "{stall:?}: {:?}", sent.elapsed());
            (499, "cancelled")
        }
    };
    let reply = pending.join().unwrap();
    assert_eq!(
        reply.status,
        status,
        "{stall:?} {leave:?}: {}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(code(&reply).1, name, "{stall:?} {leave:?}");
    // No guest started, and nothing was bound after the stall.
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        guests,
        "{stall:?}"
    );
    if !matches!(stall, Stall::Setup) {
        assert_eq!(
            harness.world.binds.load(Ordering::Acquire),
            binds,
            "{stall:?}"
        );
    }
    // Leaving the invocation must not discard the independently budgeted compilation.
    // Once released, it publishes one complete entry and leaves no staging files.
    drop(gate);
    wait_for_abandoned_steps(&harness);
    let leftover = cache_entries(&harness);
    assert_eq!(leftover.len(), 1, "{stall:?}: cached entry: {leftover:?}");
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200, "{stall:?}");
    assert_eq!(
        harness.world.usage.lock().unwrap().last().unwrap()["cold_start"],
        false,
        "{stall:?}: the later invocation must reuse the completed compilation"
    );
    // A following execute is admitted.
    let next = harness
        .world
        .add(&guest(&[], 64, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    assert_eq!(harness.run(&Spec::new(&next)).status, 200, "{stall:?}");
}

macro_rules! stalled_steps {
    ($($name:ident: $stall:expr, $leave:expr;)*) => {$(
        #[test]
        fn $name() {
            stalled_step($stall, $leave);
        }
    )*};
}

stalled_steps! {
    setup_stalled_past_until_is_a_timeout: Stall::Setup, Leave::Timeout(1500);
    setup_stalled_then_cancelled_is_cancelled: Stall::Setup, Leave::Cancel;
    validation_stalled_past_until_is_a_timeout: Stall::Validate, Leave::Timeout(1500);
    validation_stalled_then_cancelled_is_cancelled: Stall::Validate, Leave::Cancel;
    cache_read_stalled_past_until_is_a_timeout: Stall::Read, Leave::Timeout(1500);
    cache_read_stalled_then_cancelled_is_cancelled: Stall::Read, Leave::Cancel;
    compilation_stalled_past_until_is_a_timeout: Stall::Compile, Leave::Timeout(1500);
    compilation_stalled_then_cancelled_is_cancelled: Stall::Compile, Leave::Cancel;
    cache_publication_stalled_past_until_is_a_timeout: Stall::Publish, Leave::Timeout(2500);
    cache_publication_stalled_then_cancelled_is_cancelled: Stall::Publish, Leave::Cancel;
}

#[test]
fn a_large_cold_artifact_is_validated_under_the_deadline_and_cancellation() {
    // Gate per-invocation validation: worker-owned preparation can outlive a
    // cancelled call, and a short call may time out before preparation starts.
    fn install(harness: &Harness, stall: Stall) -> Gate {
        assert!(matches!(stall, Stall::Validate));
        let (reached_tx, reached) = mpsc::channel();
        let (release, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        harness.server.cache_hooks().set(move |stage| {
            if stage == falcone_serverless_worker::cache::hooks::Stage::InvocationValidate {
                let _ = reached_tx.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(LONG);
            }
        });
        Gate {
            reached,
            _release: release,
        }
    }
    // About 48 MiB of component: a data segment that validation must scan.
    let big = guest(
        &[],
        768,
        &[
            (4096, &"x".repeat(48 * 1024 * 1024 - 8192)),
            (1024, OK_JSON),
        ],
        &ret(OK_JSON.len()),
    );
    assert!(big.len() > 40 * 1024 * 1024);
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&big);
    // Cancellation during validation.
    let spec = Spec::new(&digest);
    let gate = install(&harness, Stall::Validate);
    let pending = harness.spawn(&spec);
    gate.reached.recv_timeout(LONG).unwrap();
    let sent = Instant::now();
    assert_eq!(harness.cancel(&spec.activation).status, 200);
    assert!(
        harness
            .server
            .wait_running(0, BUDGET.saturating_sub(sent.elapsed()))
            .is_some()
    );
    assert!(sent.elapsed() < BUDGET, "{:?}", sent.elapsed());
    assert_eq!(pending.join().unwrap().status, 499);
    drop(gate);
    wait_for_abandoned_steps(&harness);
    // A short timeout during validation.
    let spec = Spec::new(&digest).with(|s| s.timeout_ms = 1500);
    let gate = install(&harness, Stall::Validate);
    let started = Instant::now();
    let pending = harness.spawn(&spec);
    gate.reached.recv_timeout(LONG).unwrap();
    let reply = pending.join().unwrap();
    assert_eq!(code(&reply).1, "timeout");
    assert!(
        started.elapsed() < Duration::from_millis(1500) + BUDGET,
        "{:?}",
        started.elapsed()
    );
    drop(gate);
    wait_for_abandoned_steps(&harness);
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
}

// --- tests: HTTP ceilings, transfer deadlines and slot recovery ---------------------------

fn tight(config: &mut ServerConfig) {
    let deadlines = Deadlines {
        header: Duration::from_millis(700),
        body: Duration::from_millis(900),
        idle: Duration::from_millis(400),
        response: Duration::from_millis(900),
    };
    config.execute_deadlines = deadlines;
    config.control_deadlines = deadlines;
}

/// After a case: no connection is held, and a normal execute and a cancel both succeed.
fn recovered(harness: &Arc<Harness>, case: &str) {
    assert!(
        harness.server.wait_connections((0, 0), LONG),
        "{case}: a connection leaked"
    );
    let digest = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200, "{case}");
    assert_eq!(
        code(&harness.cancel("act-none-0001")).1,
        "not_found",
        "{case}"
    );
}

fn closed_within(mut stream: TcpStream, bound: Duration, case: &str) {
    let started = Instant::now();
    stream.set_read_timeout(Some(LONG)).unwrap();
    let mut sink = Vec::new();
    let _ = stream.read_to_end(&mut sink);
    assert!(
        started.elapsed() < bound,
        "{case}: closed after {:?}",
        started.elapsed()
    );
}

#[test]
fn http_ceilings_and_transfer_deadlines_hold_over_a_real_socket_and_slots_recover() {
    let harness = Arc::new(Harness::with(2, tight));
    let guests = || {
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire)
    };
    // Oversized headers are refused without running anything.
    let mut head = b"POST /v1/execute HTTP/1.1\r\nX-Padding: ".to_vec();
    head.extend(std::iter::repeat_n(b'a', 20 * 1024));
    head.extend_from_slice(b"\r\nContent-Length: 0\r\n\r\n");
    let mut stream = connect(harness.execute_addr());
    stream.write_all(&head).unwrap();
    let reply = read_reply(stream).expect("a response");
    assert_eq!(
        code(&reply),
        (413, "request_too_large".into(), "headers_too_large".into())
    );
    recovered(&harness, "oversized headers");
    // An oversized request is refused from its headers, before its body is read.
    let reply = post_headers_only(harness.execute_addr(), "/v1/execute", 8 * 1024 * 1024 + 1);
    assert_eq!(
        code(&reply),
        (413, "request_too_large".into(), "body_too_large".into())
    );
    recovered(&harness, "oversized request");
    // A connection that sends nothing is closed within the idle bound.
    closed_within(
        connect(harness.execute_addr()),
        Duration::from_millis(400) + Duration::from_secs(2),
        "silent",
    );
    recovered(&harness, "silent");
    // One that drips header bytes is closed at the absolute header deadline.
    let mut stream = connect(harness.execute_addr());
    let started = Instant::now();
    stream.write_all(b"POST /v1/execute HTTP/1.1\r\n").unwrap();
    loop {
        // Each byte arrives well inside the idle timeout; only the absolute deadline can end it.
        std::thread::sleep(Duration::from_millis(100));
        if stream.write_all(b"X").is_err() || started.elapsed() > Duration::from_secs(5) {
            break;
        }
        let mut probe = [0u8; 1];
        stream.set_nonblocking(true).unwrap();
        if matches!(stream.read(&mut probe), Ok(0)) {
            break;
        }
        stream.set_nonblocking(false).unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_millis(700) + Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    recovered(&harness, "dripped headers");
    // A body that stalls is closed within the idle bound, and nothing ran.
    let before = guests();
    let mut stream = connect(harness.execute_addr());
    stream
        .write_all(format!("POST /v1/execute HTTP/1.1\r\nAuthorization: {}\r\nContent-Length: 1000\r\n\r\n0123456789", identity::authorization()).as_bytes())
        .unwrap();
    closed_within(
        stream,
        Duration::from_millis(400) + Duration::from_secs(2),
        "stalled body",
    );
    assert_eq!(guests(), before);
    recovered(&harness, "stalled body");
    // The control listener has its own limits: an oversized control body is refused.
    let reply = post_headers_only(harness.control_addr(), "/v1/cancel", 1024 * 1024);
    assert_eq!(
        code(&reply),
        (413, "request_too_large".into(), "body_too_large".into())
    );
    recovered(&harness, "oversized control body");
}

#[test]
fn a_slow_reader_of_a_large_response_is_cut_off_and_releases_its_permit() {
    let harness = Arc::new(Harness::with(2, tight));
    // About 8 MiB of log text per response: 500 lines of 8192 two-byte characters.
    let message = "é".repeat(8192);
    let digest = harness.world.add(&logging(&message, 500));
    let spec = |_| {
        Spec::new(&digest).with(|s| {
            s.imports = vec!["logging"];
            s.max_host_calls = 2000;
        })
    };
    let mut readers = Vec::new();
    for index in 0..2 {
        let mut stream = connect(harness.execute_addr());
        let body = spec(index).request().to_string();
        let authorization = identity::authorization();
        let head = format!(
            "POST /v1/execute HTTP/1.1\r\nAuthorization: {authorization}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        readers.push(stream);
    }
    // Both executions finish (their slots are released before the response is written).
    assert!(harness.server.wait_running(0, LONG).is_some());
    // Each client keeps reading, a few hundred bytes every ten milliseconds, so every write
    // the server makes progresses within a small fraction of the response deadline. A
    // deadline renewed per write would never expire for such a reader.
    let stop = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel();
    let handles: Vec<_> = readers
        .into_iter()
        .map(|mut stream| {
            let stop = Arc::clone(&stop);
            let started = started_tx.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 256];
                let (mut total, mut reads) = (0usize, 0usize);
                stream.set_read_timeout(Some(LONG)).unwrap();
                while !stop.load(Ordering::Acquire) {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            if reads == 0 {
                                let _ = started.send(());
                            }
                            total += count;
                            reads += 1;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                // Past the cut-off, what the server had queued is drained at full speed.
                let mut rest = Vec::new();
                let _ = stream.read_to_end(&mut rest);
                (reads, total + rest.len())
            })
        })
        .collect();
    drop(started_tx);
    // The response deadline runs from the first byte of the response written.
    for _ in 0..2 {
        started_rx.recv_timeout(LONG).expect("a response started");
    }
    // The permits are released at the one absolute response deadline, within the termination
    // budget, although both clients are still reading with continuing progress.
    assert!(
        harness
            .server
            .wait_connections((0, 0), Duration::from_millis(900) + BUDGET),
        "a slow reader held its permit past the absolute response deadline"
    );
    stop.store(true, Ordering::Release);
    for handle in handles {
        let (reads, total) = handle.join().unwrap();
        assert!(reads >= 3, "the client was not reading: {reads} reads");
        // The response was cut off: a maximum-size result carries over 8,000,000 bytes.
        assert!(
            total < 8_000_000,
            "the whole response was delivered: {total}"
        );
    }
    recovered(&harness, "slow readers");
}

#[test]
fn jobs_use_the_profile_limit_even_after_http_expiry() {
    for runtime_ms in [1200, 1800] {
        let harness = Arc::new(Harness::with(1, |config| {
            config.job_profiles = serde_json::from_value(json!({
                "profile-local@1": {"wasm": {"max_runtime": runtime_ms}, "oci": {"max_runtime": 900}}
            })).unwrap();
        }));
        let digest = harness.world.add(&spin());
        harness.warm(&Spec::blocking(&digest));
        let before = harness.world.actions.count.load(Ordering::Acquire);
        let mut request = Spec::blocking(&digest)
            .with(|s| {
                s.deadline_secs = -5;
                s.timeout_ms = 1;
            })
            .request();
        let profile = &request["projection"]["language_profile"];
        let key = format!(
            "{}@{}",
            profile["name"].as_str().unwrap(),
            profile["version"].as_str().unwrap()
        );
        // Use the fixture's exact pinned profile, without guessing its version.
        assert_eq!(key, "profile-local@1");
        request["execution_kind"] = json!("job");
        let start = Instant::now();
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(
            code(&reply),
            (
                500,
                "execution_failed".into(),
                "max_runtime_exceeded".into()
            )
        );
        assert!(
            !reply.json()["result"]["retryable"]
                .as_bool()
                .unwrap_or(true)
        );
        assert!(start.elapsed() >= Duration::from_millis(runtime_ms));
        assert!(start.elapsed() < Duration::from_millis(runtime_ms) + BUDGET);
        assert_eq!(
            harness.world.actions.count.load(Ordering::Acquire),
            before + 1
        );
        assert_eq!(reply.json()["class"], "non_retryable");
    }
}

#[test]
fn disconnect_does_not_cancel_an_accepted_job() {
    let harness = Arc::new(Harness::with(1, |config| {
        config.job_profiles = serde_json::from_value(json!({
            "profile-local@1": {"wasm": {"max_runtime": 1500}, "oci": {"max_runtime": 100}}
        }))
        .unwrap();
    }));
    let digest = harness.world.add(&spin());
    harness.warm(&Spec::blocking(&digest));
    let mut request = Spec::blocking(&digest)
        .with(|s| s.deadline_secs = -5)
        .request();
    request["execution_kind"] = json!("job");
    let body = request.to_string();
    let mut stream = connect(harness.execute_addr());
    let started = Instant::now();
    let authorization = identity::authorization();
    write!(
        stream,
        "POST /v1/execute HTTP/1.1\r\nAuthorization: {authorization}\r\nHost: worker\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    )
    .unwrap();
    harness.wait_acted(1);
    drop(stream);
    assert!(harness.server.wait_running(1, BUDGET).is_some());
    assert!(
        harness
            .server
            .wait_running(0, Duration::from_secs(4))
            .is_some()
    );
    assert!(started.elapsed() >= Duration::from_millis(1500));
}

#[test]
fn a_job_without_a_profile_policy_is_refused_before_execution() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&spin());
    let mut request = Spec::blocking(&digest).request();
    request["execution_kind"] = json!("job");
    let reply = post(
        harness.execute_addr(),
        "/v1/execute",
        request.to_string().as_bytes(),
    );
    assert_eq!(
        code(&reply),
        (
            400,
            "invalid_request".into(),
            "job_profile_not_configured".into()
        )
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
}

#[test]
fn usage_keeps_failed_cold_and_retried_attempts_separate_without_prices() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&guest(&[], 64, &[], "unreachable"));
    let spec = Spec::new(&digest);
    for number in 1..=2 {
        let mut request = spec.request();
        request["activity"] =
            json!({"workflow_id":"workflow-1", "run_id":"run-1", "activity_id":"activity-1"});
        let attempt = format!("usage-attempt-{number}");
        request["attempt_id"] = json!(attempt);
        request["attempt_number"] = json!(number);
        request["credential"]["attempt"] = json!(attempt);
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(reply.json()["status"], "failure", "{}", reply.json());
    }
    let records = harness.world.usage.lock().unwrap();
    assert_eq!(records.len(), 2);
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/wasm-attempt-usage/v1.schema.json"
    ))
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (index, record) in records.iter().enumerate() {
        assert!(validator.is_valid(record));
        for field in ["price", "cost", "currency", "rate", "billable"] {
            let mut priced = record.clone();
            priced[field] = json!(1);
            assert!(!validator.is_valid(&priced));
        }
        assert_eq!(record["outcome"], "failed");
        assert_eq!(record["retry_ordinal"], index);
        assert_eq!(record["cold_start"], index == 0);
        assert!(record["load_duration_ns"].as_u64().unwrap() > 0);
        assert!(record["execution_duration_ns"].as_u64().unwrap() > 0);
        let expected = [
            "activity",
            "event",
            "activation_id",
            "attempt_id",
            "logical_key",
            "tenant",
            "workspace",
            "function_revision",
            "retry_ordinal",
            "outcome",
            "cold_start",
            "memory_cache_hit",
            "load_duration_ns",
            "execution_duration_ns",
        ];
        let fields = record.as_object().unwrap();
        assert_eq!(fields.len(), expected.len());
        assert!(expected.iter().all(|field| fields.contains_key(*field)));
    }
    assert_eq!(records[0]["activity"], records[1]["activity"]);
    assert_eq!(
        records[0]["activity"],
        json!({"workflow_id":"workflow-1", "run_id":"run-1", "activity_id":"activity-1"})
    );
    assert_eq!(
        records[0]["function_revision"],
        spec.request()["admitted_revision"]
    );
    assert_eq!(
        records[0]["function_revision"],
        records[1]["function_revision"]
    );
    assert_ne!(records[0]["attempt_id"], records[1]["attempt_id"]);
    assert_eq!(records[0]["logical_key"], records[1]["logical_key"]);
    assert_eq!(
        records[0]["logical_key"],
        spec.request()["invocation"]["invocation_key"]
    );
    assert_eq!(records[0]["activation_id"], records[1]["activation_id"]);
}

#[test]
fn workspace_override_is_refused_and_audited_before_binding() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&guest(&[], 64, &[], &ret(0)));
    let spec = Spec::new(&digest);
    for in_params in [false, true] {
        let mut request = spec.request();
        if in_params {
            request["params"]["workspace"] = json!("other-workspace");
        } else {
            request["workspace"] = json!("other-workspace");
        }
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(
            code(&reply),
            (400, "invalid_request".into(), "workspace_mismatch".into())
        );
    }
    let audits = harness.world.rejected.lock().unwrap();
    assert_eq!(audits.len(), 2);
    for audit in audits.iter() {
        assert_eq!(audit["detail"]["reason"], "workspace_mismatch");
        assert!(!audit.to_string().contains("other-workspace"));
    }
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
}

#[test]
fn artifact_signatures_gate_compilation_cache_load_and_instantiation() {
    use falcone_serverless_worker::artifact_signature::signing_message;
    for cached in [false, true] {
        let harness = Harness::new(1);
        let raw = success();
        let digest = harness.world.add(&raw);
        let spec = Spec::new(&digest);
        if cached {
            assert_eq!(harness.run(&spec).status, 200);
        }
        let hooks = harness.server.cache_hooks();
        let validations = hooks.validations.load(Ordering::Acquire);
        let loads = hooks.deserializations.load(Ordering::Acquire);
        let binds = harness.world.binds.load(Ordering::Acquire);
        let mut refusals = 0;
        for case in [
            "unsigned",
            "tampered",
            "wrong-signature",
            "wrong-revision",
            "wrong-builder",
            "wrong-source",
            "unknown-key",
        ] {
            let mut evidence = artifact_evidence(&digest);
            let mut bytes = raw.clone();
            match case {
                "tampered" => bytes.push(0),
                "wrong-signature" => evidence.signature[0] ^= 1,
                "wrong-revision" => evidence.provenance.revision = "another-revision".into(),
                "wrong-builder" => evidence.provenance.builder = "another-builder".into(),
                "wrong-source" => evidence.provenance.source_digest = "unbound".into(),
                "unknown-key" => evidence.key_id = "../escape".into(),
                _ => {}
            }
            // Valid signatures with inappropriate provenance must also be refused.
            if matches!(case, "wrong-revision" | "wrong-builder" | "wrong-source") {
                evidence.signature = artifact_signer()
                    .sign(&signing_message(&evidence.provenance))
                    .as_ref()
                    .to_vec();
            }
            harness
                .world
                .artifacts
                .lock()
                .unwrap()
                .insert(digest.clone(), bytes);
            *harness.world.signature_override.lock().unwrap() = Some(if case == "unsigned" {
                None
            } else {
                Some(evidence)
            });
            let reply = harness.run(&spec);
            assert_eq!(
                code(&reply),
                (
                    422,
                    "artifact_signature_invalid".into(),
                    "artifact_signature_invalid".into()
                ),
                "{case}"
            );
            refusals += 1;
            assert_eq!(
                harness.world.signature_rejections.load(Ordering::Acquire),
                refusals
            );
            assert_eq!(hooks.validations.load(Ordering::Acquire), validations);
            assert_eq!(hooks.deserializations.load(Ordering::Acquire), loads);
            assert_eq!(harness.world.binds.load(Ordering::Acquire), binds);
        }
        harness
            .world
            .artifacts
            .lock()
            .unwrap()
            .insert(digest.clone(), raw);
        *harness.world.signature_override.lock().unwrap() = None;
        assert_eq!(harness.run(&spec).status, 200);
    }
}

// Service identity is exercised here so the same cases run in the restricted pod suite.
#[test]
fn service_identity_rejects_invalid_tokens_before_loading_or_binding() {
    let signing = identity::Signing::new();
    let jwks = identity::JwksServer::new(vec![signing.jwk("one")], false);
    let policy = identity::policy(&jwks.endpoint);
    let harness = Harness::with(1, |c| c.service_identity = Some(policy.clone()));
    let digest = harness.world.add(&success());
    let execute = Spec::new(&digest).request().to_string();
    let cancel = json!({"version":"1", "type":"cancel", "activation_id":"act-auth-0001", "attempt_id":"att-local-0001", "cancel":{"state":"requested"}}).to_string();
    let mut tokens = vec![None, Some("Bearer unsigned".into())];
    let claims = identity::claims();
    for aud in [json!(null), json!(["test-worker"]), json!(42)]
        .into_iter()
        .chain(
            policy
                .audiences
                .values()
                .filter(|v| *v != "test-worker")
                .map(|v| json!(v)),
        )
    {
        let mut bad = claims.clone();
        bad["aud"] = aud;
        tokens.push(Some(format!("Bearer {}", signing.token("one", &bad))));
    }
    for (field, value) in [
        ("azp", json!("controller")),
        ("azp", json!("build-orchestration")),
        ("azp", json!("unknown")),
        ("iss", json!("https://unlisted.invalid/realms/test")),
        ("iat", json!(0)),
        ("exp", json!(0)),
        ("exp", json!(claims["iat"].as_u64().unwrap() + 301)),
        ("iat", json!(claims["iat"].as_u64().unwrap() + 60)),
        ("iat", json!(1.5)),
    ] {
        let mut bad = claims.clone();
        bad[field] = value;
        tokens.push(Some(format!("Bearer {}", signing.token("one", &bad))));
    }
    for field in ["iss", "aud", "azp", "iat", "exp"] {
        let mut bad = claims.clone();
        bad.as_object_mut().unwrap().remove(field);
        tokens.push(Some(format!("Bearer {}", signing.token("one", &bad))));
        let duplicate = format!(
            "{{\"{field}\":{},{}",
            claims[field],
            &claims.to_string()[1..]
        );
        tokens.push(Some(format!(
            "Bearer {}",
            signing.sign(r#"{"alg":"ES256","kid":"one"}"#, &duplicate)
        )));
    }
    for header in [
        r#"{"alg":"none","kid":"one"}"#,
        r#"{"alg":"HS256","kid":"one"}"#,
        r#"{"alg":"ES256","alg":"ES256","kid":"one"}"#,
        r#"{"alg":"ES256","kid":"one","crit":["test"]}"#,
        r#"{"alg":"ES256","kid":"absent"}"#,
    ] {
        tokens.push(Some(format!(
            "Bearer {}",
            signing.sign(header, &claims.to_string())
        )));
    }
    let mut expired = claims.clone();
    let now = claims["iat"].as_u64().unwrap();
    expired["iat"] = json!(now - 200);
    expired["exp"] = json!(now - 100);
    tokens.push(Some(format!("Bearer {}", signing.token("one", &expired))));
    let other = identity::Signing::new();
    tokens.push(Some(format!("Bearer {}", other.token("one", &claims))));
    for token in &tokens {
        for (addr, path, body) in [
            (harness.execute_addr(), "/v1/execute", execute.as_bytes()),
            (harness.control_addr(), "/v1/cancel", cancel.as_bytes()),
        ] {
            assert_eq!(post_as(addr, path, token.as_deref(), body).status, 401);
        }
    }
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        0
    );
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    assert_eq!(harness.world.artifact_reads.load(Ordering::Acquire), 0);
    assert!(harness.world.signature_rejections.load(Ordering::Acquire) == 0);
    // Unknown-kid requests cannot cause repeated refetches.
    assert_eq!(jwks.calls.load(Ordering::Relaxed), 1);
    let valid = format!("Bearer {}", signing.token("one", &claims));
    assert_eq!(
        post_as(
            harness.execute_addr(),
            "/v1/execute",
            Some(&valid),
            execute.as_bytes()
        )
        .status,
        200
    );
    // Authorized cancel reaches operation handling (the named attempt has finished).
    assert_eq!(
        post_as(
            harness.control_addr(),
            "/v1/cancel",
            Some(&valid),
            cancel.as_bytes()
        )
        .status,
        404
    );
    assert_eq!(
        post_as(harness.control_addr(), "/v1/update", Some(&valid), b"{}").status,
        401
    );
}

#[test]
fn service_identity_empty_cache_outage_and_missing_policy_fail_closed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/jwks", listener.local_addr().unwrap());
    drop(listener);
    for policy in [None, Some(identity::policy(&endpoint))] {
        let harness = Harness::with(1, |c| c.service_identity = policy);
        for (addr, path) in [
            (harness.execute_addr(), "/v1/execute"),
            (harness.control_addr(), "/v1/cancel"),
        ] {
            assert_eq!(
                post_as(addr, path, Some(&identity::authorization()), b"{}").status,
                401
            );
            assert_eq!(post_as(addr, path, None, b"{}").status, 401);
        }
        assert_eq!(
            harness
                .server
                .hooks()
                .guests_started
                .load(Ordering::Acquire),
            0
        );
        assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
        assert_eq!(harness.world.artifact_reads.load(Ordering::Acquire), 0);
    }
}

#[test]
fn service_identity_accepts_rotated_key_within_the_cache_bound() {
    use falcone_serverless_worker::server::identity::Verifier;
    let signing = identity::Signing::new();
    let jwks = identity::JwksServer::new(vec![signing.jwk("old")], false);
    let verifier = Verifier::new(identity::policy(&jwks.endpoint)).unwrap();
    let old = format!("Bearer {}", signing.token("old", &identity::claims()));
    assert!(verifier.verify(Some(&old), "execute"));
    let rotated = identity::Signing::new();
    *jwks.body.lock().unwrap() = json!({"keys":[rotated.jwk("new")]});
    let new = format!("Bearer {}", rotated.token("new", &identity::claims()));
    assert!(!verifier.verify(Some(&new), "cancel"));
    let started = Instant::now();
    // The production refetch interval is tested, with no shortened or disabled test policy.
    std::thread::sleep(Duration::from_secs(30));
    assert!(verifier.verify(Some(&new), "execute"));
    assert!(verifier.verify(Some(&new), "cancel"));
    assert!(started.elapsed() < Duration::from_secs(600));
    assert!(!verifier.verify(Some(&old), "execute"));
    assert_eq!(jwks.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn service_identity_pool_scope_comes_only_from_trusted_configuration() {
    let harness = Harness::new(1);
    let digest = harness.world.add(&success());
    for field in ["tenant", "workspace"] {
        let mut request = Spec::new(&digest).request();
        request["credential"][field] = json!("other-scope");
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(reply.status, 401);
    }
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
    assert_eq!(harness.world.artifact_reads.load(Ordering::Acquire), 0);
    assert_eq!(
        harness
            .server
            .hooks()
            .guests_started
            .load(Ordering::Acquire),
        0
    );
}

#[test]
fn interactive_profiles_refuse_before_artifact_load_and_admit_python() {
    for profiles in [Some(vec!["python@1".into()]), Some(vec![])] {
        let harness = Harness::with(1, |config| config.interactive_profiles = profiles.clone());
        let digest = harness.world.add(&success());
        let mut request = Spec::new(&digest).request();
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(
            code(&reply),
            (
                409,
                "runtime_mode_not_supported".into(),
                "profile_not_admitted".into()
            )
        );
        assert_eq!(reply.json()["result"]["retryable"], false);
        assert_eq!(harness.world.artifact_reads.load(Ordering::Acquire), 0);
        assert_eq!(harness.world.binds.load(Ordering::Acquire), 0);
        assert_eq!(
            harness
                .server
                .cache_hooks()
                .validations
                .load(Ordering::Acquire),
            0
        );
        request["projection"]["language_profile"]["name"] = json!("python");
        let reply = post(
            harness.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert_eq!(
            reply.status,
            if profiles.as_ref().unwrap().is_empty() {
                409
            } else {
                200
            }
        );
    }
}

#[test]
fn interactive_profiles_do_not_change_job_admission() {
    let harness = Harness::with(1, |config| {
        config.interactive_profiles = Some(vec![]);
        config.job_profiles = serde_json::from_value(json!({
            "profile-local@1": {"wasm": {"max_runtime": 30000}, "oci": {"max_runtime": 100}}
        }))
        .unwrap();
    });
    let digest = harness.world.add(&success());
    let mut request = Spec::new(&digest).request();
    request["execution_kind"] = json!("job");
    let reply = post(
        harness.execute_addr(),
        "/v1/execute",
        request.to_string().as_bytes(),
    );
    assert_eq!(reply.status, 200);
    assert_eq!(harness.world.binds.load(Ordering::Acquire), 1);
}

#[test]
fn probes_track_dependencies_and_are_isolated_from_execution_listeners() {
    use falcone_serverless_worker::server::{LocalPlatform, ProbeConfig};
    let dir = TempDir::new("probes");
    let artifacts = dir.0.join("artifacts");
    let keys = identity::Signing::new();
    let jwks = identity::JwksServer::new(vec![keys.jwk("probe")], false);
    let mut config = config(&dir, 1);
    config.service_identity = Some(identity::policy(&jwks.endpoint));
    config.probe = Some(ProbeConfig {
        addr: "127.0.0.1:0".parse().unwrap(),
        startup_path: "/custom-start".into(),
        readiness_path: "/custom-ready".into(),
    });
    let server = Server::start(config, Arc::new(LocalPlatform::new(&artifacts))).unwrap();
    let probe = server.probe_addr().unwrap();
    let get = |addr, path: &str| {
        let mut stream = connect(addr);
        write!(stream, "GET {path} HTTP/1.1\r\nHost: worker\r\n\r\n").unwrap();
        let mut bytes = String::new();
        stream.read_to_string(&mut bytes).unwrap();
        bytes
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap()
    };
    assert_eq!(get(probe, "/custom-ready"), 503);
    assert_eq!(get(probe, "/livez"), 200);
    std::fs::create_dir(&artifacts).unwrap();
    assert_eq!(get(probe, "/custom-ready"), 200);
    assert_eq!(get(probe, "/custom-start"), 200);
    std::fs::remove_dir(&artifacts).unwrap();
    assert_eq!(get(probe, "/custom-ready"), 503);
    assert_eq!(get(probe, "/livez"), 200);
    std::fs::create_dir(&artifacts).unwrap();
    assert_eq!(get(probe, "/custom-ready"), 200);
    *jwks.body.lock().unwrap() = json!({"keys": []});
    assert_eq!(get(probe, "/custom-ready"), 503);
    assert_eq!(get(probe, "/livez"), 200);
    *jwks.body.lock().unwrap() = json!({"keys": [keys.jwk("probe")]});
    assert_eq!(get(probe, "/custom-ready"), 200);
    drop(jwks); // joins the stand-in before the next request; no timing sleeps.
    assert_eq!(get(probe, "/custom-ready"), 503);
    assert_eq!(get(probe, "/livez"), 200);
    for path in ["/custom-start", "/custom-ready", "/livez"] {
        for addr in [server.execute_addr(), server.control_addr()] {
            assert_eq!(get(addr, path), 404);
        }
        assert_eq!(post_as(probe, path, None, b"{}").status, 404);
    }
    for path in ["/v1/execute", "/v1/cancel", "/v1/update"] {
        assert_eq!(get(probe, path), 404);
        assert_eq!(post_as(probe, path, None, b"{}").status, 404);
    }
    assert_eq!(
        post_as(server.execute_addr(), "/v1/execute", None, b"{}").status,
        401
    );
    assert_eq!(
        post_as(server.control_addr(), "/v1/cancel", None, b"{}").status,
        401
    );
    assert_eq!(
        post_as(server.control_addr(), "/v1/update", None, b"{}").status,
        401
    );
}

#[test]
fn alpha_fetcher_layout_is_verified_by_the_existing_worker() {
    use falcone_serverless_worker::server::LocalPlatform;
    use std::process::{Command, Stdio};
    let dir = TempDir::new("alpha-fetcher");
    let artifacts = dir.0.join("artifacts");
    let roots = dir.0.join("roots");
    std::fs::create_dir(&artifacts).unwrap();
    std::fs::create_dir(&roots).unwrap();
    let raw = success();
    let digest = format!("sha256:{:x}", Sha256::digest(&raw));
    let fixture = json!({"component": raw, "digest": digest,
        "evidence": artifact_evidence(&digest), "root": artifact_root()});
    let script = "import json,sys; import test_fetch; test_fetch.deliver_fixture(json.load(sys.stdin), sys.argv[1])";
    let mut child = Command::new("python3")
        .args(["-B", "-c", script])
        .arg(&artifacts)
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/alpha"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(fixture.to_string().as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    // Persist only the detached evidence and public verification material.
    let key_id = artifact_evidence(&digest).key_id;
    std::fs::write(
        roots.join(format!("{key_id}.json")),
        serde_json::to_vec(&artifact_root()).unwrap(),
    )
    .unwrap();
    let platform = LocalPlatform::new(&artifacts).with_trust_roots(&roots);
    assert!(platform.ready());
    assert_eq!(platform.artifact(&digest).unwrap(), raw);
    assert!(platform.verify_artifact("rev-local-0001", &digest, &raw));
    let server = Server::start(config(&dir, 1), Arc::new(platform)).unwrap();
    let request = Spec::new(&digest).request().to_string();
    assert_eq!(
        post(server.execute_addr(), "/v1/execute", request.as_bytes()).status,
        200
    );
    std::fs::remove_file(roots.join(format!("{key_id}.json"))).unwrap();
    assert_eq!(
        code(&post(
            server.execute_addr(),
            "/v1/execute",
            request.as_bytes()
        )),
        (
            422,
            "artifact_signature_invalid".into(),
            "artifact_signature_invalid".into()
        )
    );
    std::fs::remove_file(artifacts.join(format!("{}.wasm", &digest[7..]))).unwrap();
    assert_eq!(
        code(&post(
            server.execute_addr(),
            "/v1/execute",
            request.as_bytes()
        )),
        (
            500,
            "execution_failed".into(),
            "artifact_unavailable".into()
        )
    );
    if std::env::var("FS_TEST_CLUSTER").as_deref() == Ok("1") {
        let signing = identity::Signing::new();
        let cluster_fixture = json!({
            "artifact": fixture,
            "jwks": {"keys": [signing.jwk("alpha")]},
            "authorization": format!("Bearer {}", signing.token("alpha", &identity::claims())),
            "request": Spec::new(&digest).request()
        });
        let mut child = Command::new("python3")
            .arg(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../deploy/alpha/install_test.py"),
            )
            .env("FS_ALPHA_FIXTURE", "stdin")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(cluster_fixture.to_string().as_bytes())
            .unwrap();
        let status = child.wait().unwrap();
        assert!(
            status.success() || status.code() == Some(77),
            "cluster alpha fetch qualification failed"
        );
    } else {
        eprintln!("SKIP: alpha fetch cluster qualification: FS_TEST_CLUSTER is unset");
    }
}

/// Live #505 proof: supplied bytes only; never invokes the Python compiler.
#[test]
fn alpha_python_execution_proof() {
    use std::process::{Command, Stdio};
    if std::env::var("FS_TEST_CLUSTER").as_deref() != Ok("1") {
        eprintln!("SKIP: alpha Python proof: FS_TEST_CLUSTER is unset");
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut command = Command::new("python3");
    command.arg(root.join("deploy/alpha/install_test.py"));
    command.env("FS_ALPHA_PROOF", "1");
    let input = std::env::var_os("FS_ALPHA_PYTHON_ARTIFACT").and_then(|path| {
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("SKIP: operator Python artifact metadata unavailable");
            return None;
        };
        let metadata: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!metadata["artifact_id"].as_str().unwrap().is_empty());
        let Ok(raw) = std::fs::read(metadata["component_path"].as_str().unwrap()) else {
            eprintln!("SKIP: operator-built Python component unavailable");
            return None;
        };
        let digest = format!("sha256:{:x}", Sha256::digest(&raw));
        assert_eq!(metadata["sha256"], digest, "operator artifact digest mismatch");
        let validated = falcone_serverless_worker::artifact::validate::validate(
            &raw, 64 * 1024 * 1024,
        ).unwrap();
        let mut request = Spec::new(&digest).with(|s| s.memory_bytes = 768 * 1024 * 1024).request();
        request["projection"]["imports"] = json!(validated.imports);
        request["projection"]["language_profile"] = json!({"name":"python", "version":"1"});
        request["projection"]["grants"] = json!([
            {"family":"storage", "interface":"falcone:host/storage@0.2.0", "scope":{"prefixes":["alpha-proof/"]}},
            {"family":"http", "interface":"falcone:host/http@0.2.0", "scope":{"hosts":["alpha-proof.invalid"]}},
            {"family":"event", "interface":"falcone:host/events@0.2.0", "scope":{"topics":["alpha-proof"]}},
            {"family":"workflow", "interface":"falcone:host/workflows@0.2.0", "scope":{"targets":["alpha-proof"]}}
        ]);
        request["credential"]["allowed_capabilities"] = json!(
            request["projection"]["grants"].as_array().unwrap().iter().map(|grant| {
                let mut grant = grant.clone();
                grant["interface"] = json!(grant["interface"].as_str().unwrap().replace("@0.2.0", "@0.1.0"));
                grant
            }).collect::<Vec<_>>()
        );
        let signing = identity::Signing::new();
        // Pre-sign short-lived service identities for a slow cold compile; the
        // driver selects only an identity whose issue time has already arrived.
        // Tokens travel over stdin only, never through a file or ConfigMap.
        let claims = identity::claims();
        let authorizations: Vec<_> = (0..31).map(|minute| {
            let mut scheduled = claims.clone();
            let issued = claims["iat"].as_u64().unwrap() + minute * 60;
            scheduled["iat"] = json!(issued);
            scheduled["exp"] = json!(issued + 300);
            json!({"not_before": issued, "value": format!("Bearer {}", signing.token("alpha", &scheduled))})
        }).collect();
        json!({
            "authorizations": authorizations,
            "artifact": {"component": raw, "digest": digest,
                "evidence": artifact_evidence(&digest), "root": artifact_root()},
            "jwks": {"keys": [signing.jwk("alpha")]},
            "authorization": format!("Bearer {}", signing.token("alpha", &identity::claims())),
            "request": request, "proof": metadata
        }).into()
    });
    if input.is_some() {
        command
            .env("FS_ALPHA_FIXTURE", "stdin")
            .stdin(Stdio::piped());
    }
    let mut child = command.spawn().unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
    }
    let status = child.wait().unwrap();
    assert!(
        status.success() || status.code() == Some(77),
        "alpha Python proof failed"
    );
}

#[test]
fn shared_compilation_survives_repeated_short_calls_without_using_step_capacity() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let harness = Arc::new(Harness::new(2));
    let other = harness
        .world
        .add(&guest(&[], 2, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    assert_eq!(harness.run(&Spec::new(&other)).status, 200);
    let digest = harness.world.add(&success());
    let count = Arc::new(AtomicUsize::new(0));
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let compiles = count.clone();
    harness.server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            compiles.fetch_add(1, Ordering::AcqRel);
            let _ = arrived.send(());
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let first = harness.spawn(&Spec::new(&digest).with(|s| s.timeout_ms = 300));
    reached.recv_timeout(LONG).unwrap();
    let second = harness.spawn(&Spec::new(&digest).with(|s| s.timeout_ms = 300));
    assert_eq!(first.join().unwrap().status, 504);
    assert_eq!(second.join().unwrap().status, 504);
    for _ in 0..5 {
        assert_eq!(
            harness
                .run(&Spec::new(&digest).with(|s| s.timeout_ms = 100))
                .status,
            504
        );
        assert_eq!(harness.run(&Spec::new(&other)).status, 200);
    }
    assert_eq!(count.load(Ordering::Acquire), 1);
    drop(release);
    wait_for_abandoned_steps(&harness);
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
    assert_eq!(count.load(Ordering::Acquire), 1);
}

#[test]
fn local_components_are_prepared_at_start_and_on_arrival_after_signature_verification() {
    use falcone_serverless_worker::server::LocalPlatform;
    struct Counted {
        inner: LocalPlatform,
        reads: AtomicUsize,
    }
    impl Platform for Counted {
        fn preparation_candidates(
            &self,
            handled: &std::collections::HashSet<String>,
        ) -> Vec<(String, String)> {
            self.inner.preparation_candidates(handled)
        }
        fn preparation_stamp(&self, digest: &str) -> Option<String> {
            self.inner.preparation_stamp(digest)
        }
        fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
            self.reads.fetch_add(1, Ordering::AcqRel);
            self.inner.artifact(digest)
        }
        fn verify_artifact(&self, revision: &str, digest: &str, bytes: &[u8]) -> bool {
            self.inner.verify_artifact(revision, digest, bytes)
        }
        fn bind(
            &self,
            context: &Context,
            credential: Secret,
        ) -> Result<Arc<dyn Bindings>, Unavailable> {
            self.inner.bind(context, credential)
        }
    }
    let dir = TempDir::new("preparation");
    let artifacts = dir.0.join("artifacts");
    let roots = dir.0.join("roots");
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::create_dir_all(&roots).unwrap();
    let write = |bytes: &[u8], signed: bool| {
        let digest = format!("sha256:{:x}", Sha256::digest(bytes));
        let hex = digest.strip_prefix("sha256:").unwrap();
        std::fs::write(artifacts.join(format!("{hex}.wasm")), bytes).unwrap();
        let mut evidence = artifact_evidence(&digest);
        std::fs::write(
            roots.join(format!("{}.json", evidence.key_id)),
            serde_json::to_vec(&artifact_root()).unwrap(),
        )
        .unwrap();
        if !signed {
            evidence.signature[0] ^= 1;
        }
        std::fs::write(
            artifacts.join(format!("{hex}.signature.json")),
            serde_json::to_vec(&evidence).unwrap(),
        )
        .unwrap();
    };
    write(&success(), true);
    let platform = Arc::new(Counted {
        inner: LocalPlatform::new(&artifacts).with_trust_roots(&roots),
        reads: AtomicUsize::new(0),
    });
    let server = Server::start(config(&dir, 1), platform.clone()).unwrap();
    let entries = || {
        std::fs::read_dir(dir.0.join("cache"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "cache"))
            .count()
    };
    let wait = |wanted| {
        let until = Instant::now() + LONG;
        while entries() != wanted {
            assert!(
                Instant::now() < until,
                "background preparation did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(1);
    let original = format!("{:x}", Sha256::digest(success()));
    std::fs::copy(
        artifacts.join(format!("{original}.signature.json")),
        artifacts.join(format!("{}.signature.json", "0".repeat(64))),
    )
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let compiles = count.clone();
    let validations = Arc::new(AtomicUsize::new(0));
    let observed = validations.clone();
    server.cache_hooks().set(move |stage| {
        if stage == falcone_serverless_worker::cache::hooks::Stage::Validate {
            observed.fetch_add(1, Ordering::AcqRel);
        }
        if stage == falcone_serverless_worker::cache::hooks::Stage::Compile {
            compiles.fetch_add(1, Ordering::AcqRel);
        }
    });
    write(
        &guest(&[], 2, &[(1024, OK_JSON)], &ret(OK_JSON.len())),
        true,
    );
    wait(2);
    write(&spin(), false);
    write(b"invalid component", true);
    let until = Instant::now() + LONG;
    while validations.load(Ordering::Acquire) < 2 || server.abandoned_running() != 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Wait for two real scans: neither invalid signature nor failed validation retries.
    let until = Instant::now() + LONG;
    let scanned = server.hooks().preparation_scans.load(Ordering::Acquire);
    while server.hooks().preparation_scans.load(Ordering::Acquire) < scanned + 2 {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let reads = platform.reads.load(Ordering::Acquire);
    let scans = server.hooks().preparation_scans.load(Ordering::Acquire);
    let until = Instant::now() + LONG;
    while server.hooks().preparation_scans.load(Ordering::Acquire) < scans + 2 {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(validations.load(Ordering::Acquire), 2);
    assert_eq!(entries(), 2);
    assert_eq!(platform.reads.load(Ordering::Acquire), reads);
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert_eq!(server.running(), 0);
    // Replacing failed evidence makes the previously rejected digest eligible again.
    write(&spin(), true);
    wait(3);
}

#[test]
fn shutdown_kills_and_reaps_worker_owned_compilation_after_the_caller_leaves() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let dir = TempDir::new("compile-shutdown");
    let config = config(&dir, 1);
    let world = Arc::new(World::default());
    let digest = world.add(&success());
    let server = Server::start(config, world).unwrap();
    let hooks = server.cache_hooks();
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    hooks.set(move |stage| {
        if stage == Stage::ChildSpawned {
            arrived.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let addr = server.execute_addr();
    let request = Spec::new(&digest)
        .with(|s| s.timeout_ms = 300)
        .request()
        .to_string();
    let pending = std::thread::spawn(move || post(addr, "/v1/execute", request.as_bytes()));
    reached.recv_timeout(LONG).unwrap();
    let pid = hooks.child_pid.load(Ordering::Acquire);
    assert_eq!(pending.join().unwrap().status, 504);
    let started = Instant::now();
    let shutdown = std::thread::spawn(move || drop(server));
    // The accept loop exits only after shutdown has set the shared stop flag.
    while TcpStream::connect_timeout(&addr, Duration::from_millis(20)).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(release);
    shutdown.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "compile child survived shutdown or was not reaped"
    );
}

#[test]
fn transient_preparation_failure_recovers_and_completed_components_are_released() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let harness = Harness::new(1);
    let digest = harness.world.add(&success());
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    harness.server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            observed.fetch_add(1, Ordering::AcqRel);
        }
        if stage == Stage::ChildSpawned && observed.load(Ordering::Acquire) == 1 {
            panic!("transient compiler failure");
        }
    });
    assert_eq!(harness.run(&Spec::new(&digest)).status, 500);
    let pid = harness
        .server
        .cache_hooks()
        .child_pid
        .load(Ordering::Acquire);
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "panic left the compiler child alive or unreaped"
    );
    let until = Instant::now() + LONG;
    loop {
        let response = harness.run(&Spec::new(&digest));
        if response.status == 200 {
            break;
        }
        assert_eq!(response.status, 500);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(attempts.load(Ordering::Acquire), 2);
    let loads = harness
        .server
        .cache_hooks()
        .deserializations
        .load(Ordering::Acquire);
    // Each completed job is removed. Later calls authenticate and deserialize the
    // disk entry instead of keeping every revision's native component resident.
    for _ in 0..4 {
        assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
    }
    assert_eq!(
        harness
            .server
            .cache_hooks()
            .deserializations
            .load(Ordering::Acquire),
        loads + 4
    );
    assert_eq!(attempts.load(Ordering::Acquire), 2);
}

#[test]
fn background_preparation_retries_signature_published_before_component() {
    use falcone_serverless_worker::server::LocalPlatform;
    let dir = TempDir::new("signature-first");
    let artifacts = dir.0.join("artifacts");
    let roots = dir.0.join("roots");
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::create_dir_all(&roots).unwrap();
    let bytes = success();
    let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    let hex = digest.strip_prefix("sha256:").unwrap();
    let evidence = artifact_evidence(&digest);
    std::fs::write(
        roots.join(format!("{}.json", evidence.key_id)),
        serde_json::to_vec(&artifact_root()).unwrap(),
    )
    .unwrap();
    std::fs::write(
        artifacts.join(format!("{hex}.signature.json")),
        serde_json::to_vec(&evidence).unwrap(),
    )
    .unwrap();
    let server = Server::start(
        config(&dir, 1),
        Arc::new(LocalPlatform::new(&artifacts).with_trust_roots(&roots)),
    )
    .unwrap();
    let until = Instant::now() + LONG;
    while server.hooks().preparation_scans.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    std::fs::write(artifacts.join(format!("{hex}.wasm")), bytes).unwrap();
    let until = Instant::now() + LONG;
    while std::fs::read_dir(dir.0.join("cache"))
        .unwrap()
        .filter_map(Result::ok)
        .all(|e| e.path().extension().is_none_or(|ext| ext != "cache"))
    {
        assert!(
            Instant::now() < until,
            "signature-first artifact was never prepared"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.running(), 0);
}

/// Kills the trusted compile child as it starts, for the first `failures` compilations, and
/// counts every start. A hook rather than a wrapper script: the restricted pod that runs this
/// suite has no shell.
fn kill_compiler(server: &Server, failures: usize) -> Arc<AtomicUsize> {
    use falcone_serverless_worker::cache::hooks::Stage;
    use rustix::process::{Pid, Signal, kill_process};
    let hooks = server.cache_hooks();
    let weak = Arc::downgrade(&hooks);
    let spawns = Arc::new(AtomicUsize::new(0));
    let counted = spawns.clone();
    hooks.set(move |stage| {
        if stage == Stage::ChildSpawned && counted.fetch_add(1, Ordering::AcqRel) < failures {
            let pid = weak.upgrade().unwrap().child_pid.load(Ordering::Acquire);
            kill_process(Pid::from_raw(pid as i32).unwrap(), Signal::KILL).unwrap();
        }
    });
    spawns
}

#[test]
fn a_compiler_killed_on_its_first_attempt_is_retried_by_a_later_call() {
    let harness = Harness::new(1);
    let spawns = kill_compiler(&harness.server, 1);
    let digest = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&digest)).status, 500);
    let until = Instant::now() + LONG;
    loop {
        let response = harness.run(&Spec::new(&digest));
        if response.status == 200 {
            break;
        }
        assert_eq!(response.status, 500);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
    assert_eq!(spawns.load(Ordering::Acquire), 2);
}

#[test]
fn simultaneous_successful_calls_share_one_compilation() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let harness = Arc::new(Harness::new(2));
    let digest = harness.world.add(&success());
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    harness.server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            observed.fetch_add(1, Ordering::AcqRel);
            arrived.send(()).unwrap();
            held.lock().unwrap().recv_timeout(LONG).unwrap();
        }
    });
    let first = harness.spawn(&Spec::new(&digest));
    reached.recv_timeout(LONG).unwrap();
    let second = harness.spawn(&Spec::new(&digest));
    let until = Instant::now() + LONG;
    while harness
        .server
        .hooks()
        .compilation_waits
        .load(Ordering::Acquire)
        < 2
    {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    release.send(()).unwrap();
    assert_eq!(first.join().unwrap().status, 200);
    assert_eq!(second.join().unwrap().status, 200);
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert!(
        harness
            .world
            .usage
            .lock()
            .unwrap()
            .iter()
            .all(|fact| fact["cold_start"] == true)
    );
}

#[test]
fn transient_compiler_failure_recovers_after_four_failed_attempts() {
    let harness = Harness::new(1);
    let spawns = kill_compiler(&harness.server, 4);
    let digest = harness.world.add(&success());
    let until = Instant::now() + Duration::from_secs(40);
    loop {
        let response = harness.run(&Spec::new(&digest));
        if response.status == 200 {
            break;
        }
        assert_eq!(response.status, 500);
        assert!(Instant::now() < until, "transient failure became permanent");
        std::thread::yield_now();
    }
    assert_eq!(spawns.load(Ordering::Acquire), 5);
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
}

#[test]
fn validation_timeout_records_interrupted_load_duration() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let harness = Arc::new(Harness::new(1));
    let digest = harness.world.add(&success());
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    harness.server.cache_hooks().set(move |stage| {
        if stage == Stage::InvocationValidate {
            arrived.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let pending = harness.spawn(&Spec::new(&digest).with(|s| s.timeout_ms = 300));
    reached.recv_timeout(LONG).unwrap();
    assert_eq!(pending.join().unwrap().status, 504);
    assert!(
        harness.world.usage.lock().unwrap().last().unwrap()["load_duration_ns"]
            .as_u64()
            .unwrap()
            > 0
    );
    drop(release);
    wait_for_abandoned_steps(&harness);
}

#[test]
fn shutdown_answers_both_active_and_queued_compilation_waiters() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let dir = TempDir::new("queued-shutdown");
    let world = Arc::new(World::default());
    let first = world.add(&success());
    let second = world.add(&guest(&[], 2, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    let server = Server::start(config(&dir, 2), world).unwrap();
    let hooks = server.cache_hooks();
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    hooks.set(move |stage| {
        if stage == Stage::ChildSpawned {
            arrived.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let addr = server.execute_addr();
    let invoke = |digest: &str| {
        let request = Spec::new(digest)
            .with(|s| s.timeout_ms = 8000)
            .request()
            .to_string();
        std::thread::spawn(move || post(addr, "/v1/execute", request.as_bytes()))
    };
    let active = invoke(&first);
    reached.recv_timeout(LONG).unwrap();
    let pid = hooks.child_pid.load(Ordering::Acquire);
    let queued = invoke(&second);
    let until = Instant::now() + LONG;
    while server.hooks().compilation_waits.load(Ordering::Acquire) < 2 {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let started = Instant::now();
    let shutdown = std::thread::spawn(move || drop(server));
    while TcpStream::connect_timeout(&addr, Duration::from_millis(20)).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::yield_now();
    }
    drop(release);
    shutdown.join().unwrap();
    for waiter in [active, queued] {
        assert_eq!(
            code(&waiter.join().unwrap()),
            (500, "execution_failed".into(), "internal_error".into())
        );
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn background_preparation_stops_retrying_an_always_failing_compiler() {
    use falcone_serverless_worker::server::LocalPlatform;

    let dir = TempDir::new("bounded-preparation");
    let artifacts = dir.0.join("artifacts");
    let roots = dir.0.join("roots");
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::create_dir_all(&roots).unwrap();
    let bytes = success();
    let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    let hex = digest.strip_prefix("sha256:").unwrap();
    let evidence = artifact_evidence(&digest);
    std::fs::write(
        roots.join(format!("{}.json", evidence.key_id)),
        serde_json::to_vec(&artifact_root()).unwrap(),
    )
    .unwrap();
    let server = Server::start(
        config(&dir, 1),
        Arc::new(LocalPlatform::new(&artifacts).with_trust_roots(&roots)),
    )
    .unwrap();
    // Published only now, so that no compilation starts before the hook is in place.
    let attempts = kill_compiler(&server, usize::MAX);
    std::fs::write(artifacts.join(format!("{hex}.wasm")), bytes).unwrap();
    std::fs::write(
        artifacts.join(format!("{hex}.signature.json")),
        serde_json::to_vec(&evidence).unwrap(),
    )
    .unwrap();
    let spawns = || attempts.load(Ordering::Acquire);
    let until = Instant::now() + Duration::from_secs(20);
    while spawns() < 3 {
        assert!(Instant::now() < until, "background retries did not run");
        std::thread::sleep(Duration::from_millis(10));
    }
    // The next backoff is four seconds. Observe several scans beyond it,
    // without any invocation to drive a retry.
    std::thread::sleep(Duration::from_secs(7));
    assert_eq!(spawns(), 3);
    drop(server);
}

// --- component status ----------------------------------------------------------------------

/// A component directory and trust roots, as the dispatcher's sync leaves them.
struct Components {
    dir: TempDir,
}

impl Components {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        std::fs::create_dir_all(dir.0.join("artifacts")).unwrap();
        std::fs::create_dir_all(dir.0.join("roots")).unwrap();
        let key_id = artifact_evidence(&Self::digest(b"")).key_id;
        std::fs::write(
            dir.0.join("roots").join(format!("{key_id}.json")),
            serde_json::to_vec(&artifact_root()).unwrap(),
        )
        .unwrap();
        Self { dir }
    }

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    fn path(&self, digest: &str, suffix: &str) -> std::path::PathBuf {
        self.dir
            .0
            .join("artifacts")
            .join(format!("{}{suffix}", &digest[7..]))
    }

    fn sign(&self, digest: &str) {
        std::fs::write(
            self.path(digest, ".signature.json"),
            serde_json::to_vec(&artifact_evidence(digest)).unwrap(),
        )
        .unwrap();
    }

    /// Signature first, then the component, as the sync publishes them.
    fn add(&self, bytes: &[u8]) -> String {
        let digest = Self::digest(bytes);
        self.sign(&digest);
        std::fs::write(self.path(&digest, ".wasm"), bytes).unwrap();
        digest
    }

    fn start(&self, change: impl FnOnce(&mut ServerConfig)) -> Server {
        use falcone_serverless_worker::server::LocalPlatform;
        let mut config = config(&self.dir, 2);
        change(&mut config);
        let platform = LocalPlatform::new(self.dir.0.join("artifacts"))
            .with_trust_roots(self.dir.0.join("roots"));
        Server::start(config, Arc::new(platform)).unwrap()
    }
}

fn status_request(digests: &[&str]) -> String {
    json!({"version": "1", "type": "component_status", "digests": digests}).to_string()
}

/// The state and, for a failure, the reason of each digest, in request order.
fn statuses(server: &Server, digests: &[&str]) -> Vec<String> {
    let reply = post(
        server.execute_addr(),
        "/v1/components",
        status_request(digests).as_bytes(),
    );
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["version"], "1");
    assert_eq!(body["type"], "component_status");
    let components = body["components"].as_array().unwrap();
    assert_eq!(components.len(), digests.len());
    components
        .iter()
        .zip(digests)
        .map(|(component, digest)| {
            // Nothing but the digest asked about, its state and a reason: no path, no tenant.
            let mut expected = json!({"digest": digest, "state": component["state"]});
            let state = component["state"].as_str().unwrap().to_owned();
            if state != "failed" {
                assert_eq!(component, &expected);
                return state;
            }
            expected["reason"] = component["reason"].clone();
            assert_eq!(component, &expected);
            format!("failed:{}", component["reason"].as_str().unwrap())
        })
        .collect()
}

fn wait_status(server: &Server, digest: &str, wanted: &str) {
    let until = Instant::now() + LONG;
    loop {
        let state = statuses(server, &[digest]).remove(0);
        if state == wanted {
            return;
        }
        assert!(Instant::now() < until, "{wanted} not reached: {state}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn scans(server: &Server, more: usize) {
    let wanted = server.hooks().preparation_scans.load(Ordering::Acquire) + more;
    let until = Instant::now() + LONG;
    while server.hooks().preparation_scans.load(Ordering::Acquire) < wanted {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_component_added_while_the_worker_runs_is_unknown_then_preparing_then_ready() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let components = Components::new("status-lifecycle");
    let server = components.start(|_| {});
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let count = Arc::new(AtomicUsize::new(0));
    let compiles = count.clone();
    server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            compiles.fetch_add(1, Ordering::AcqRel);
            let _ = arrived.send(());
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let bytes = success();
    let digest = Components::digest(&bytes);
    assert_eq!(statuses(&server, &[&digest]), ["unknown"]);
    // The signature alone is a component that has not arrived yet.
    components.sign(&digest);
    scans(&server, 2);
    assert_eq!(statuses(&server, &[&digest]), ["unknown"]);
    components.add(&bytes);
    assert_eq!(statuses(&server, &[&digest]), ["preparing"]);
    reached.recv_timeout(LONG).unwrap();
    // A second component waits its turn behind the held compile; the answer does not.
    let queued = components.add(&spin());
    let absent = Components::digest(b"never added");
    let started = Instant::now();
    assert_eq!(
        statuses(&server, &[&digest, &queued, &absent]),
        ["preparing", "preparing", "unknown"]
    );
    assert!(started.elapsed() < Duration::from_millis(100));
    drop(release);
    wait_status(&server, &digest, "ready");
    wait_status(&server, &queued, "ready");
    assert_eq!(count.load(Ordering::Acquire), 2);
    // A removed cache entry is prepared again; a removed component is unknown.
    for entry in std::fs::read_dir(components.dir.0.join("cache")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    wait_status(&server, &digest, "ready");
    wait_status(&server, &queued, "ready");
    assert_eq!(count.load(Ordering::Acquire), 4);
    std::fs::remove_file(components.path(&digest, ".wasm")).unwrap();
    assert_eq!(statuses(&server, &[&digest]), ["unknown"]);
}

#[test]
fn a_truncated_or_replaced_cache_entry_is_not_ready_and_is_prepared_again() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let components = Components::new("status-damaged-cache");
    let digest = components.add(&success());
    let server = components.start(|_| {});
    wait_status(&server, &digest, "ready");
    let entry = std::fs::read_dir(components.dir.0.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let count = Arc::new(AtomicUsize::new(0));
    let compiles = count.clone();
    server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            compiles.fetch_add(1, Ordering::AcqRel);
            let _ = held.lock().unwrap().recv_timeout(LONG);
        }
    });
    let truncate = || {
        let file = std::fs::OpenOptions::new().write(true).open(&entry);
        file.unwrap().set_len(8).unwrap();
    };
    // Other bytes of the same length, renamed over the entry.
    let replace = || {
        let other = entry.with_extension("other");
        let length = std::fs::metadata(&entry).unwrap().len();
        std::fs::write(&other, vec![0; length as usize]).unwrap();
        std::fs::rename(other, &entry).unwrap();
    };
    let damages: [&dyn Fn(); 2] = [&truncate, &replace];
    for (round, damage) in damages.into_iter().enumerate() {
        damage();
        assert_eq!(statuses(&server, &[&digest]), ["preparing"]);
        release.send(()).unwrap();
        wait_status(&server, &digest, "ready");
        assert_eq!(count.load(Ordering::Acquire), round + 1);
    }
    // The recovered entry serves the call without another compilation.
    let reply = post(
        server.execute_addr(),
        "/v1/execute",
        Spec::new(&digest).request().to_string().as_bytes(),
    );
    assert_eq!(reply.status, 200);
    assert_eq!(count.load(Ordering::Acquire), 2);
}

#[test]
fn a_component_is_ready_again_after_a_restart_with_a_warm_cache() {
    let components = Components::new("status-restart");
    let digest = components.add(&success());
    let server = components.start(|_| {});
    wait_status(&server, &digest, "ready");
    drop(server);
    let entries = std::fs::read_dir(components.dir.0.join("cache")).unwrap();
    assert_eq!(entries.count(), 1);
    let server = components.start(|_| {});
    wait_status(&server, &digest, "ready");
    assert_eq!(
        post(
            server.execute_addr(),
            "/v1/execute",
            Spec::new(&digest).request().to_string().as_bytes()
        )
        .status,
        200
    );
}

#[test]
fn a_damaged_component_is_failed_with_a_stable_reason_until_it_is_replaced() {
    let components = Components::new("status-damaged");
    let server = components.start(|_| {});
    // Authentic bytes that are no component.
    let invalid = components.add(b"invalid component");
    wait_status(&server, &invalid, "failed:artifact_rejected");
    // Bytes that no longer match what was signed.
    let bytes = success();
    let damaged = Components::digest(&bytes);
    components.sign(&damaged);
    std::fs::write(components.path(&damaged, ".wasm"), &bytes[..8]).unwrap();
    wait_status(&server, &damaged, "failed:artifact_signature_invalid");
    // A damaged signature file, which the scan never takes as a candidate.
    let unsigned = components.add(&spin());
    std::fs::write(components.path(&unsigned, ".signature.json"), b"{").unwrap();
    wait_status(&server, &unsigned, "failed:artifact_signature_invalid");
    scans(&server, 2);
    assert_eq!(
        statuses(&server, &[&invalid, &damaged]),
        [
            "failed:artifact_rejected",
            "failed:artifact_signature_invalid"
        ]
    );
    components.add(&bytes);
    wait_status(&server, &damaged, "ready");
    components.sign(&unsigned);
    wait_status(&server, &unsigned, "ready");
}

#[test]
fn a_component_the_compiler_cannot_build_is_failed_after_the_last_background_attempt() {
    let components = Components::new("status-compiler");
    let server = components.start(|_| {});
    kill_compiler(&server, usize::MAX);
    let digest = components.add(&success());
    wait_status(&server, &digest, "preparing");
    wait_status(&server, &digest, "failed:compile_failed");
}

#[test]
fn component_status_needs_the_dispatcher_identity_and_at_most_sixteen_digests() {
    let harness = Harness::new(1);
    let digest = Components::digest(b"absent");
    let body = status_request(&[&digest]);
    let wrong = identity::Signing::new();
    let forged = format!("Bearer {}", wrong.token("test", &identity::claims()));
    for authorization in [None, Some("Bearer nonsense"), Some(forged.as_str())] {
        let reply = post_as(
            harness.execute_addr(),
            "/v1/components",
            authorization,
            body.as_bytes(),
        );
        assert_eq!(reply.status, 401);
        assert_eq!(reply.json()["reason"], "service_identity_denied");
    }
    let sixteen = vec![digest.as_str(); 16];
    assert_eq!(statuses(&harness.server, &sixteen), ["unknown"; 16]);
    let upper = digest.to_uppercase();
    for invalid in [
        status_request(&[]),
        status_request(&[digest.as_str(); 17]),
        status_request(&["../../etc/passwd"]),
        status_request(&[&upper]),
        json!({"version": "1", "type": "component_status", "digests": [digest], "path": "/"})
            .to_string(),
    ] {
        let reply = post(harness.execute_addr(), "/v1/components", invalid.as_bytes());
        assert_eq!(
            code(&reply),
            (400, "invalid_request".into(), "malformed_message".into())
        );
    }
    let elsewhere = post(harness.control_addr(), "/v1/components", body.as_bytes());
    assert_eq!(elsewhere.status, 404);
    assert_eq!(harness.world.artifact_reads.load(Ordering::Acquire), 0);
}

#[test]
fn component_status_answers_within_100_ms_while_every_execution_slot_is_busy() {
    let components = Components::new("status-busy");
    let ready = components.add(&success());
    let spinning = components.add(&spin());
    let server = components.start(|_| {});
    wait_status(&server, &ready, "ready");
    wait_status(&server, &spinning, "ready");
    let addr = server.execute_addr();
    let running = [Spec::blocking(&spinning), Spec::blocking(&spinning)].map(|spec| {
        let body = spec.with(|s| s.timeout_ms = 3000).request().to_string();
        std::thread::spawn(move || post(addr, "/v1/execute", body.as_bytes()))
    });
    assert!(server.wait_running(2, LONG).is_some());
    for _ in 0..5 {
        let started = Instant::now();
        assert_eq!(statuses(&server, &[ready.as_str(); 16]), ["ready"; 16]);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "{:?}",
            started.elapsed()
        );
    }
    assert_eq!(server.running(), 2);
    for execution in running {
        execution.join().unwrap();
    }
}

// --- tests: removal of prepared components (#547) -----------------------------------------

const UNUSED_AFTER: Duration = Duration::from_millis(300);

/// The entry file of a component in the server's compiled code cache, if it has one.
fn prepared_entry(directory: &std::path::Path, digest: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with(&format!("{digest}:")) && name.ends_with(".cache")
        })
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < until, "not reached: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn metrics(addr: SocketAddr, path: &str) -> String {
    let mut stream = connect(addr);
    let port = addr.port();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

/// The endpoint emits exactly the families catalogue revision 1.2 adds to revision 1.1,
/// with their declared types, label keys and label values.
fn assert_catalogued(response: &str) {
    let parse = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
    let old = parse(include_str!(
        "../../docs/contracts/runtime-metrics/v1.1/catalogue.json"
    ));
    let new = parse(include_str!(
        "../../docs/contracts/runtime-metrics/v1.2/catalogue.json"
    ));
    let added: Vec<_> = new["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|metric| !old["metrics"].as_array().unwrap().contains(metric))
        .collect();
    let body = response.split_once("\r\n\r\n").unwrap().1;
    let lines: Vec<_> = body.lines().collect();
    assert_eq!(lines.len(), added.len() * 2, "{body}");
    for (metric, family) in added.iter().zip(lines.chunks(2)) {
        let name = metric["name"].as_str().unwrap();
        assert_eq!(metric["component"], "worker");
        assert_eq!(metric["labels"], json!(["runtime_mode"]));
        let kind = metric["type"].as_str().unwrap();
        assert_eq!(family[0], format!("# TYPE {name} {kind}"));
        let (series, value) = family[1].rsplit_once(' ').unwrap();
        value.parse::<u64>().unwrap();
        let mode = series
            .strip_prefix(&format!("{name}{{runtime_mode=\""))
            .and_then(|rest| rest.strip_suffix("\"}"))
            .unwrap();
        assert!(
            new["label_domains"]["runtime_mode"]
                .as_array()
                .unwrap()
                .contains(&json!(mode))
        );
    }
}

#[test]
fn a_component_that_left_the_directory_is_removed_and_compiled_again_when_it_returns() {
    let components = Components::new("removal");
    let leaving = success();
    let gone = components.add(&leaving);
    let stays = components.add(&spin());
    let cache = components.dir.0.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("foreign"), b"keep").unwrap();
    let server = components.start(|config| {
        config.cache_unused_after = Some(UNUSED_AFTER);
        config.metrics_addr = Some("127.0.0.1:0".parse().unwrap());
    });
    wait_status(&server, &gone, "ready");
    wait_status(&server, &stays, "ready");

    std::fs::remove_file(components.path(&gone, ".wasm")).unwrap();
    std::fs::remove_file(components.path(&gone, ".signature.json")).unwrap();
    wait_until("removal", || prepared_entry(&cache, &gone).is_none());
    let kept = prepared_entry(&cache, &stays).expect("a present component stays");
    assert!(cache.join("foreign").exists());
    assert_eq!(statuses(&server, &[&gone, &stays]), ["unknown", "ready"]);

    let size = std::fs::metadata(kept).unwrap().len();
    let address = server.metrics_addr().unwrap();
    wait_until("metrics", || {
        let text = metrics(address, "/metrics");
        text.starts_with("HTTP/1.1 200")
            && text.contains("Content-Type: text/plain")
            && text.contains(&format!(
                "code_cache_size_bytes{{runtime_mode=\"wasm\"}} {size}\n"
            ))
            && text.contains("code_cache_removals_total{runtime_mode=\"wasm\"} 1\n")
    });
    assert_catalogued(&metrics(address, "/metrics"));
    assert!(metrics(address, "/v1/execute").starts_with("HTTP/1.1 404"));

    assert_eq!(components.add(&leaving), gone);
    wait_status(&server, &gone, "ready");
    assert!(prepared_entry(&cache, &gone).is_some());
    let request = Spec::new(&gone).request().to_string();
    let reply = post(server.execute_addr(), "/v1/execute", request.as_bytes());
    assert_eq!(reply.status, 200);
}

#[test]
fn an_expired_entry_is_removed_while_compilations_stay_queued() {
    use falcone_serverless_worker::cache::hooks::Stage;
    // No wrapper script: the restricted pod that runs this suite has no shell.
    let harness = Arc::new(Harness::with(8, |config| {
        config.cache_unused_after = Some(UNUSED_AFTER);
    }));
    // Once `slow` is set, each build takes a while.
    let slow = Arc::new(AtomicBool::new(false));
    let slowed = slow.clone();
    harness.server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile && slowed.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let leaving = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&leaving)).status, 200);
    let cache = harness.cache_dir();
    assert!(prepared_entry(&cache, &leaving).is_some());
    slow.store(true, Ordering::Release);

    // Four callers, each asking for a new component as soon as it is answered: one is
    // compiling and the others are queued for as long as this goes on.
    let stop = Arc::new(AtomicBool::new(false));
    let next = Arc::new(AtomicUsize::new(0));
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let (harness, stop, next) = (harness.clone(), stop.clone(), next.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let number = next.fetch_add(1, Ordering::AcqRel).to_string();
                    let bytes = guest(
                        &[],
                        64,
                        &[(1024, OK_JSON), (4096, &number)],
                        &ret(OK_JSON.len()),
                    );
                    harness.run(&Spec::new(&harness.world.add(&bytes)));
                }
            })
        })
        .collect();
    wait_until("a queue", || next.load(Ordering::Acquire) > 8);
    harness.world.artifacts.lock().unwrap().remove(&leaving);
    let until = Instant::now() + Duration::from_secs(15);
    while prepared_entry(&cache, &leaving).is_some() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let removed = prepared_entry(&cache, &leaving).is_none();
    stop.store(true, Ordering::Release);
    for caller in callers {
        caller.join().unwrap();
    }
    assert!(removed, "not removed while compilations were queued");
}

#[test]
fn a_component_in_use_stays_until_its_call_ends() {
    let harness = Arc::new(Harness::with(1, |config| {
        config.cache_unused_after = Some(UNUSED_AFTER);
    }));
    let digest = harness.world.add(&calling());
    let spec = Spec::new(&digest).with(|s| {
        s.imports = vec!["context", "progress"];
        s.max_host_calls = 1 << 50;
    });
    let call = harness.spawn(&spec);
    harness.wait_acted(1);
    let cache = harness.cache_dir();
    assert!(prepared_entry(&cache, &digest).is_some());

    harness.world.artifacts.lock().unwrap().remove(&digest);
    // Longer than the configured time and several sweeps.
    std::thread::sleep(Duration::from_secs(3));
    assert!(prepared_entry(&cache, &digest).is_some());
    assert!(!call.is_finished());

    assert_eq!(harness.cancel(&spec.activation).status, 200);
    assert_eq!(call.join().unwrap().status, 499);
    wait_until("removal", || prepared_entry(&cache, &digest).is_none());
}

#[test]
fn a_metrics_port_that_is_taken_does_not_stop_the_worker() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap();
    let harness = Harness::with(1, |config| config.metrics_addr = Some(address));
    assert_eq!(harness.server.metrics_addr(), None);
    let digest = harness.world.add(&success());
    assert_eq!(harness.run(&Spec::new(&digest)).status, 200);
}

/// Waits for `more` removal sweeps to complete.
fn sweeps(server: &Server, more: usize) {
    let until = server.hooks().sweeps.load(Ordering::Acquire) + more;
    wait_until("sweeps", || {
        server.hooks().sweeps.load(Ordering::Acquire) >= until
    });
}

/// A distinct component for each `number` that answers like `success`.
fn numbered(number: u8) -> Vec<u8> {
    guest(
        &[],
        2,
        &[(1024, OK_JSON), (4096, &number.to_string())],
        &ret(OK_JSON.len()),
    )
}

#[test]
fn a_sweep_leaves_symlinks_and_what_they_point_to_alone() {
    use std::os::unix::fs::symlink;
    let harness = Harness::with(1, |config| {
        config.cache_unused_after = Some(UNUSED_AFTER);
    });
    let cache = harness.cache_dir();
    let digests = [1, 2, 3].map(|number| harness.world.add(&numbered(number)));
    for digest in &digests {
        assert_eq!(harness.run(&Spec::new(digest)).status, 200);
    }
    let [to_file, to_folder, plain] =
        [0, 1, 2].map(|index| prepared_entry(&cache, &digests[index]).unwrap());

    // Two entry names become links out of the cache, to a file and to a folder.
    let outside = TempDir::new("outside");
    let file = outside.0.join("file");
    std::fs::rename(&to_file, &file).unwrap();
    symlink(&file, &to_file).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let folder = outside.0.join("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("kept"), b"keep").unwrap();
    std::fs::remove_file(&to_folder).unwrap();
    symlink(&folder, &to_folder).unwrap();

    // All three sources leave at once; the plain entry shows that a removing sweep ran.
    harness
        .world
        .artifacts
        .lock()
        .unwrap()
        .retain(|digest, _| !digests.contains(digest));
    wait_until("removal", || !plain.exists());
    sweeps(&harness.server, 2);
    assert_eq!(std::fs::read_link(&to_file).unwrap(), file);
    assert_eq!(std::fs::read_link(&to_folder).unwrap(), folder);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read(folder.join("kept")).unwrap(), b"keep");
}

/// Set in the process that runs the worker whose removal fails.
const REMOVAL_FAILURE_PROCESS: &str = "EXECUTE_API_REMOVAL_FAILURE";

/// The worker reports on standard error, so it runs in a process of its own: this suite's
/// binary again, with only this test selected.
#[test]
fn a_failing_removal_is_logged_once_while_the_worker_keeps_executing() {
    if std::env::var_os(REMOVAL_FAILURE_PROCESS).is_some() {
        return removal_fails_until_permissions_return();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "a_failing_removal_is_logged_once_while_the_worker_keeps_executing",
            "--exact",
            "--nocapture",
        ])
        .env(REMOVAL_FAILURE_PROCESS, "1")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{out}\n{log}");
    assert!(out.contains("1 passed"), "{out}");
    if log.contains("SKIP:") {
        eprintln!("SKIP: this user ignores directory permissions");
        return;
    }
    let reported: Vec<_> = log
        .lines()
        .filter(|line| line.starts_with("compiled_code_cache_removal_failed"))
        .collect();
    assert_eq!(reported.len(), 1, "{log}");
    assert!(reported[0].ends_with("reason=PermissionDenied"), "{log}");
}

/// Gives a directory its owner's permissions back, also when an assertion fails.
struct Writable<'a>(&'a std::path::Path);

impl Drop for Writable<'_> {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
    }
}

fn removal_fails_until_permissions_return() {
    use std::os::unix::fs::PermissionsExt;
    let harness = Harness::with(1, |config| {
        config.cache_unused_after = Some(UNUSED_AFTER);
    });
    let cache = harness.cache_dir();
    let stays = harness.world.add(&numbered(1));
    let leaving = harness.world.add(&numbered(2));
    for digest in [&stays, &leaving] {
        assert_eq!(harness.run(&Spec::new(digest)).status, 200);
    }
    let entry = prepared_entry(&cache, &leaving).unwrap();

    let writable = Writable(&cache);
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::write(cache.join("probe"), b"").is_ok() {
        eprintln!("SKIP: this user ignores directory permissions");
        return;
    }
    harness.world.artifacts.lock().unwrap().remove(&leaving);
    // The first sweep notes the absence; each later one tries, and fails, to remove.
    sweeps(&harness.server, 5);
    assert!(entry.exists());
    assert_eq!(harness.run(&Spec::new(&stays)).status, 200);
    sweeps(&harness.server, 1);
    assert!(entry.exists());

    drop(writable);
    wait_until("removal", || !entry.exists());
    assert_eq!(harness.run(&Spec::new(&stays)).status, 200);
}

#[path = "support/memory_cache.rs"]
mod memory_cache;

// --- readiness waits for preparation (#560) ------------------------------------------------

/// The local platform with the background preparation of chosen digests held back, and what
/// the worker reported about its wait.
struct Watched {
    inner: falcone_serverless_worker::server::LocalPlatform,
    held: Mutex<std::collections::HashSet<String>>,
    released: std::sync::Condvar,
    /// Digests in the order the background preparation took them.
    order: Mutex<Vec<String>>,
    lines: Mutex<Vec<String>>,
}

impl Watched {
    fn new(components: &Components, held: &[&str]) -> Arc<Self> {
        use falcone_serverless_worker::server::LocalPlatform;
        Arc::new(Self {
            inner: LocalPlatform::new(components.dir.0.join("artifacts"))
                .with_trust_roots(components.dir.0.join("roots")),
            held: Mutex::new(held.iter().map(|d| d.to_string()).collect()),
            released: Default::default(),
            order: Default::default(),
            lines: Default::default(),
        })
    }

    fn release(&self, digest: &str) {
        self.held.lock().unwrap().remove(digest);
        self.released.notify_all();
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    /// Waits until the background preparation has taken `digest`.
    fn taken(&self, digest: &str) {
        let until = Instant::now() + LONG;
        while !self.order.lock().unwrap().iter().any(|d| d == digest) {
            assert!(Instant::now() < until, "preparation did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Platform for Watched {
    fn preparation_candidates(
        &self,
        handled: &std::collections::HashSet<String>,
    ) -> Vec<(String, String)> {
        self.inner.preparation_candidates(handled)
    }
    fn present_components(&self) -> Vec<String> {
        self.inner.present_components()
    }
    fn component(&self, digest: &str) -> falcone_serverless_worker::server::Component {
        self.inner.component(digest)
    }
    fn component_time(&self, digest: &str) -> Option<std::time::SystemTime> {
        self.inner.component_time(digest)
    }
    fn preparation_stamp(&self, digest: &str) -> Option<String> {
        self.inner.preparation_stamp(digest)
    }
    fn preparation_waited(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_owned());
    }
    fn ready(&self) -> bool {
        self.inner.ready()
    }
    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
        self.inner.artifact(digest)
    }
    fn verify_artifact(&self, revision: &str, digest: &str, bytes: &[u8]) -> bool {
        // Executions authenticate on their own threads and are never held.
        if std::thread::current().name() == Some("component-preparation") {
            self.order.lock().unwrap().push(digest.to_owned());
            let held = self.held.lock().unwrap();
            drop(
                self.released
                    .wait_timeout_while(held, LONG, |held| held.contains(digest))
                    .unwrap(),
            );
        }
        self.inner.verify_artifact(revision, digest, bytes)
    }
    fn bind(
        &self,
        context: &Context,
        credential: Secret,
    ) -> Result<Arc<dyn Bindings>, Unavailable> {
        self.inner.bind(context, credential)
    }
}

fn waiting(components: &Components, platform: &Arc<Watched>, limit: Duration) -> Server {
    use falcone_serverless_worker::server::ProbeConfig;
    let mut config = config(&components.dir, 2);
    config.ready_after_prepare = limit;
    config.probe = Some(ProbeConfig {
        addr: "127.0.0.1:0".parse().unwrap(),
        startup_path: "/startupz".into(),
        readiness_path: "/readyz".into(),
    });
    Server::start(config, platform.clone()).unwrap()
}

fn probe_status(server: &Server, path: &str) -> u16 {
    let mut stream = connect(server.probe_addr().unwrap());
    write!(stream, "GET {path} HTTP/1.1\r\nHost: worker\r\n\r\n").unwrap();
    read_reply(stream).expect("a probe response").status
}

fn wait_ready(server: &Server) {
    let until = Instant::now() + LONG;
    while probe_status(server, "/readyz") != 200 {
        assert!(Instant::now() < until, "never ready");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The one line of the ended wait holds exactly these values and a duration.
fn assert_wait_line(platform: &Watched, prepared: usize, failed: usize, timed_out: bool) {
    let lines = platform.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let start = format!(
        "component_preparation_wait_ended prepared={prepared} failed={failed} duration_ms="
    );
    let duration = lines[0]
        .strip_prefix(&start)
        .and_then(|rest| rest.strip_suffix(&format!(" timed_out={timed_out}")))
        .unwrap_or_else(|| panic!("{}", lines[0]));
    duration.parse::<u64>().unwrap();
}

/// Sets the component's file time, `age` before now.
fn aged(components: &Components, digest: &str, age: u64) {
    std::fs::File::options()
        .write(true)
        .open(components.path(digest, ".wasm"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(age))
        .unwrap();
}

#[test]
fn readiness_waits_for_every_component_newest_first_while_execute_answers() {
    let components = Components::new("wait-order");
    let middle = components.add(&success());
    let oldest = components.add(&spin());
    let newest = components.add(&guest(&[], 2, &[(1024, OK_JSON)], &ret(OK_JSON.len())));
    aged(&components, &newest, 10);
    aged(&components, &middle, 100);
    aged(&components, &oldest, 1000);
    let platform = Watched::new(&components, &[&oldest]);
    let server = waiting(&components, &platform, LONG);
    platform.taken(&oldest);
    assert_eq!(
        *platform.order.lock().unwrap(),
        [newest.clone(), middle.clone(), oldest.clone()]
    );
    wait_status(&server, &newest, "ready");
    wait_status(&server, &middle, "ready");
    assert_eq!(probe_status(&server, "/readyz"), 503);
    assert_eq!(probe_status(&server, "/startupz"), 200);
    assert_eq!(probe_status(&server, "/livez"), 200);
    let reply = post(
        server.execute_addr(),
        "/v1/execute",
        Spec::new(&middle).request().to_string().as_bytes(),
    );
    assert_eq!(reply.status, 200);
    assert!(platform.lines().is_empty());
    platform.release(&oldest);
    wait_ready(&server);
    assert_wait_line(&platform, 3, 0, false);
    // A later component is prepared in the background and takes nothing away.
    let bytes = logging("later", 1);
    let later = Components::digest(&bytes);
    platform.held.lock().unwrap().insert(later.clone());
    components.add(&bytes);
    platform.taken(&later);
    assert_eq!(statuses(&server, &[&later]), ["preparing"]);
    assert_eq!(probe_status(&server, "/readyz"), 200);
    platform.release(&later);
    wait_status(&server, &later, "ready");
    assert_eq!(platform.lines().len(), 1);
}

#[test]
fn failed_components_do_not_hold_readiness() {
    let components = Components::new("wait-failed");
    components.add(&success());
    components.add(b"invalid component");
    let unsigned = components.add(&spin());
    let mut evidence = artifact_evidence(&unsigned);
    evidence.signature[0] ^= 1;
    std::fs::write(
        components.path(&unsigned, ".signature.json"),
        serde_json::to_vec(&evidence).unwrap(),
    )
    .unwrap();
    let platform = Watched::new(&components, &[]);
    let server = waiting(&components, &platform, LONG);
    wait_ready(&server);
    assert_wait_line(&platform, 1, 2, false);
}

#[test]
fn components_with_unusable_evidence_are_counted_as_failed() {
    let components = Components::new("wait-evidence");
    // Present, but never a preparation candidate: nothing else is in the directory.
    let malformed = components.add(&success());
    std::fs::write(components.path(&malformed, ".signature.json"), b"{not json").unwrap();
    let mismatched = components.add(&spin());
    let other = Components::digest(b"some other component");
    std::fs::write(
        components.path(&mismatched, ".signature.json"),
        serde_json::to_vec(&artifact_evidence(&other)).unwrap(),
    )
    .unwrap();
    // A signature whose component has not arrived is not a present component.
    components.sign(&other);
    let platform = Watched::new(&components, &[]);
    let server = waiting(&components, &platform, LONG);
    wait_ready(&server);
    assert_eq!(
        statuses(&server, &[&malformed, &mismatched]),
        ["failed:artifact_signature_invalid"; 2]
    );
    assert_wait_line(&platform, 0, 2, false);
}

#[test]
fn the_time_limit_ends_the_wait_for_preparation() {
    let components = Components::new("wait-limit");
    let digest = components.add(&success());
    let platform = Watched::new(&components, &[&digest]);
    let limit = Duration::from_secs(2);
    let started = Instant::now();
    let server = waiting(&components, &platform, limit);
    assert_eq!(probe_status(&server, "/readyz"), 503);
    wait_ready(&server);
    assert!(started.elapsed() >= limit);
    assert_eq!(statuses(&server, &[&digest]), ["preparing"]);
    assert_wait_line(&platform, 0, 0, true);
    platform.release(&digest);
    wait_status(&server, &digest, "ready");
    assert_eq!(platform.lines().len(), 1);
}

#[test]
fn a_removed_component_is_no_longer_waited_for() {
    let components = Components::new("wait-removed");
    let taken = components.add(&success());
    let queued = components.add(&spin());
    aged(&components, &queued, 100);
    let platform = Watched::new(&components, &[&taken]);
    let server = waiting(&components, &platform, LONG);
    platform.taken(&taken);
    assert_eq!(probe_status(&server, "/readyz"), 503);
    std::fs::remove_file(components.path(&queued, ".wasm")).unwrap();
    std::fs::remove_file(components.path(&taken, ".wasm")).unwrap();
    wait_ready(&server);
    assert_wait_line(&platform, 0, 0, false);
    platform.release(&taken);
}

#[test]
fn without_a_wait_or_a_component_readiness_is_as_before() {
    let components = Components::new("wait-zero");
    let digest = components.add(&success());
    let platform = Watched::new(&components, &[&digest]);
    let server = waiting(&components, &platform, Duration::ZERO);
    assert_eq!(probe_status(&server, "/readyz"), 200);
    platform.release(&digest);
    wait_status(&server, &digest, "ready");
    assert!(platform.lines().is_empty());
    drop(server);

    let components = Components::new("wait-empty");
    let platform = Watched::new(&components, &[]);
    let server = waiting(&components, &platform, LONG);
    wait_ready(&server);
    assert_wait_line(&platform, 0, 0, false);
}

#[test]
fn with_the_code_cache_disabled_nothing_is_waited_for() {
    const CHILD: &str = "EXECUTE_API_CACHE_DISABLED_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The switch is read from the process environment: a process of its own.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "with_the_code_cache_disabled_nothing_is_waited_for",
            ])
            .env(CHILD, "1")
            .env("FS_CODE_CACHE_DISABLED", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        return;
    }
    let components = Components::new("wait-disabled");
    components.add(&success());
    let platform = Watched::new(&components, &[]);
    let server = waiting(&components, &platform, LONG);
    assert_eq!(probe_status(&server, "/readyz"), 200);
    assert!(platform.lines().is_empty());
}
