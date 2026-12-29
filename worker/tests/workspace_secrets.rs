//! Functions read chosen workspace secrets at run time (issue #550): a real worker on loopback
//! sockets, guests compiled from WAT and a Falcone that answers the grant requests in the form
//! of its contract host-secret-grant-api v1 and grants only to a signed credential it verifies
//! (compact JWS, EdDSA). The last case runs the worker binary and searches
//! everything it wrote for a marker value.
#![cfg(target_os = "linux")]
#![allow(dead_code)]

use falcone_serverless_worker::api::Ceilings;
use falcone_serverless_worker::host::{Bindings, Context, HostError, Operation, Reply};
use falcone_serverless_worker::server::{
    Platform, Secret, SecretsEndpoint, Server, ServerConfig, Unavailable,
};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[path = "support/execute_api_fixtures.rs"]
mod support;
use support::*;

/// Distinct in every eight characters, and needs no JSON escape.
const VALUE: &str = "Zq7-marker-4fK9x+w2/Lm8Rt";
const DENIED: &str = r#"{"verdict":"deny","error":"secret-access-denied"}"#;

/// A program the suite starts. In the restricted pod it runs beside the image's own.
fn sibling(variable: &str, built: &str) -> std::path::PathBuf {
    std::env::var_os(variable).map_or_else(|| built.into(), Into::into)
}

// --- guest ----------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Returns the value with a dot after every character, which proves what it read without
    /// the worker finding it.
    Spell,
    /// Logs the value and returns it.
    Echo,
    /// Fails with the value as the error text.
    Raise,
    /// Logs the value one record per line, as Python's `print` does, and returns nothing.
    Print,
}

/// Reads one name. A denied read answers `"denied"`.
fn reader(name: &str, mode: Mode) -> Vec<u8> {
    const PREFIX: &str = r#"{"statusCode":200,"body":""#;
    const REFUSED: &str = r#"{"statusCode":200,"body":"denied"}"#;
    let finish = |at: &str| {
        format!(
            "(i32.store8 (local.get {at}) (i32.const 34))
             (i32.store8 offset=1 (local.get {at}) (i32.const 125))
             (i32.store (i32.const 4) (i32.const 8192))
             (i32.store (i32.const 8) (i32.sub (i32.add (local.get {at}) (i32.const 2)) (i32.const 8192)))
             (i32.const 0)"
        )
    };
    let body = match mode {
        Mode::Spell => format!(
            "(loop $next
               (i32.store8 (local.get $out) (i32.load8_u (i32.add (local.get $value) (local.get $i))))
               (i32.store8 offset=1 (local.get $out) (i32.const 46))
               (local.set $out (i32.add (local.get $out) (i32.const 2)))
               (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $next (i32.lt_u (local.get $i) (local.get $length))))
             {}",
            finish("$out")
        ),
        Mode::Echo => format!(
            "(call $log (i32.const 1) (local.get $value) (local.get $length) (i32.const 0) (i32.const 0) (i32.const 3100))
             (memory.copy (local.get $out) (local.get $value) (local.get $length))
             (local.set $out (i32.add (local.get $out) (local.get $length)))
             {}",
            finish("$out")
        ),
        Mode::Print => format!(
            "(local.set $start (i32.const 0))
             (loop $next
               (if (if (result i32) (i32.eq (local.get $i) (local.get $length))
                     (then (i32.const 1))
                     (else (i32.eq (i32.load8_u (i32.add (local.get $value) (local.get $i))) (i32.const 10))))
                 (then
                   (call $log (i32.const 1)
                     (i32.add (local.get $value) (local.get $start))
                     (i32.sub (local.get $i) (local.get $start))
                     (i32.const 0) (i32.const 0) (i32.const 3100))
                   (local.set $start (i32.add (local.get $i) (i32.const 1)))))
               (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $next (i32.le_u (local.get $i) (local.get $length))))
             {}",
            finish("$out")
        ),
        Mode::Raise => "(i32.store8 (i32.const 0) (i32.const 1))
             (i32.store8 (i32.const 4) (i32.const 1))
             (i32.store (i32.const 8) (local.get $value))
             (i32.store (i32.const 12) (local.get $length))
             (i32.const 0)"
            .to_owned(),
    };
    let wat = format!(
        r#"(component
      (import "falcone:host/logging@0.2.0" (instance $logging
        (type $error-type (variant (case "denied") (case "limit-exceeded") (case "timeout") (case "cancelled")))
        (export "host-error" (type $error (eq $error-type)))
        (type $level-type (enum "debug" "info" "warn" "error"))
        (export "level" (type $level (eq $level-type)))
        (type $field-type (record (field "name" string) (field "value" string)))
        (export "field" (type $field (eq $field-type)))
        (export "log" (func (param "severity" $level) (param "message" string) (param "fields" (list $field)) (result (result (error $error)))))))
      (import "falcone:host/secrets@0.2.0" (instance $secrets
        (type $error-type (variant (case "denied") (case "limit-exceeded") (case "timeout") (case "cancelled")))
        (export "host-error" (type $error (eq $error-type)))
        (export "get" (func (param "name" string) (result (result string (error $error)))))))
      (type $bytes (list u8))
      (type $herror (variant (case "invalid-input" string) (case "failed" string)))
      (type $result (result $bytes (error $herror)))
      (type $handle (func (param "params" $bytes) (result $result)))
      (core module $libc
        (memory (export "memory") 64)
        (global $heap (mut i32) (i32.const 65536))
        (func (export "realloc") (param $old i32) (param $oldsize i32) (param $align i32) (param $size i32) (result i32)
          (local $ptr i32)
          (local.set $ptr (global.get $heap))
          (global.set $heap (i32.add (local.get $ptr) (local.get $size)))
          (local.get $ptr)))
      (core instance $libc (instantiate $libc))
      (alias core export $libc "memory" (core memory $memory))
      (alias core export $libc "realloc" (core func $realloc))
      (alias export $logging "log" (func $log))
      (core func $log (canon lower (func $log) (memory $memory)))
      (alias export $secrets "get" (func $get))
      (core func $get (canon lower (func $get) (memory $memory) (realloc (func $realloc))))
      (core module $guest
        (import "host" "memory" (memory 64))
        (import "host" "log" (func $log (param i32 i32 i32 i32 i32 i32)))
        (import "host" "get" (func $get (param i32 i32 i32)))
        (data (i32.const 1024) "{refused}")
        (data (i32.const 2048) "{name}")
        (data (i32.const 8192) "{prefix}")
        (func (export "handle") (param i32 i32) (result i32)
          (local $value i32) (local $length i32) (local $out i32) (local $i i32) (local $start i32)
          (call $get (i32.const 2048) (i32.const {name_length}) (i32.const 3000))
          (if (i32.load8_u (i32.const 3000))
            (then
              (i32.store (i32.const 4) (i32.const 1024))
              (i32.store (i32.const 8) (i32.const {refused_length}))
              (return (i32.const 0))))
          (local.set $value (i32.load (i32.const 3004)))
          (local.set $length (i32.load (i32.const 3008)))
          (local.set $out (i32.const {after_prefix}))
          {body}))
      (core instance $host (export "memory" (memory $memory)) (export "log" (func $log)) (export "get" (func $get)))
      (core instance $guest (instantiate $guest (with "host" (instance $host))))
      (func $handle (type $handle) (canon lift (core func $guest "handle")
        (memory $memory) (realloc (func $realloc)) string-encoding=utf8))
      (instance $handler (export "handler-error" (type $herror)) (export "handle" (func $handle)))
      (export "falcone:host/handler@0.2.0" (instance $handler)))"#,
        refused = wat_bytes(REFUSED),
        refused_length = REFUSED.len(),
        name = wat_bytes(name),
        name_length = name.len(),
        prefix = wat_bytes(PREFIX),
        after_prefix = 8192 + PREFIX.len(),
    );
    wat::parse_str(&wat).unwrap_or_else(|error| panic!("{error}\n{wat}"))
}

fn spelled(value: &str) -> String {
    value.chars().flat_map(|c| [c, '.']).collect()
}

// --- credentials ----------------------------------------------------------------------------

/// Falcone's signing key: made for this run and kept in memory.
fn issuer() -> &'static Ed25519KeyPair {
    static ISSUER: OnceLock<Ed25519KeyPair> = OnceLock::new();
    ISSUER.get_or_init(|| {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    })
}

/// The bytes of unpadded base64url text.
fn decode(text: &str) -> Option<Vec<u8>> {
    let (mut bits, mut count, mut bytes) = (0_u32, 0, Vec::new());
    for symbol in text.bytes() {
        let digit = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a' + 26,
            b'0'..=b'9' => symbol - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(digit);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(bytes)
}

/// The compact JWS of `claims`.
fn sign(claims: &Value) -> String {
    let header = json!({"alg": "EdDSA", "typ": "JWT", "kid": "issuer-1"});
    let input = format!(
        "{}.{}",
        identity::encode(header.to_string().as_bytes()),
        identity::encode(claims.to_string().as_bytes())
    );
    let signature = issuer().sign(input.as_bytes());
    format!("{input}.{}", identity::encode(signature.as_ref()))
}

/// The claims of a token that Falcone signed, for this audience, and that is current.
fn verify(token: &str) -> Option<Value> {
    let (input, signature) = token.rsplit_once('.')?;
    UnparsedPublicKey::new(&ED25519, issuer().public_key().as_ref())
        .verify(input.as_bytes(), &decode(signature)?)
        .ok()?;
    let claims: Value = serde_json::from_slice(&decode(input.split_once('.')?.1)?).ok()?;
    let now = unix_now();
    (claims["aud"] == "falcone-host-capabilities"
        && claims["iat"].as_u64()? <= now
        && now < claims["exp"].as_u64()?)
    .then_some(claims)
}

/// The message with the signed form of its own credential.
fn signed(mut body: Value) -> Value {
    body["signed_credential"] = json!(sign(&body["credential"]));
    body
}

// --- Falcone --------------------------------------------------------------------------------

type Answer = Arc<dyn Fn(&Value) -> (u16, String) + Send + Sync>;

struct Falcone {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<Value>>>,
    running: Arc<AtomicUsize>,
    most_at_once: Arc<AtomicUsize>,
}

impl Falcone {
    fn new(answer: impl Fn(&Value) -> (u16, String) + Send + Sync + 'static) -> Self {
        Self::serving(None, answer)
    }

    fn serving(
        tls: Option<Arc<rustls::ServerConfig>>,
        answer: impl Fn(&Value) -> (u16, String) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let falcone = Self {
            address: listener.local_addr().unwrap(),
            requests: Arc::default(),
            running: Arc::default(),
            most_at_once: Arc::default(),
        };
        let answer: Answer = Arc::new(answer);
        let (requests, running, most) = (
            falcone.requests.clone(),
            falcone.running.clone(),
            falcone.most_at_once.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (answer, requests) = (answer.clone(), requests.clone());
                let (running, most) = (running.clone(), most.clone());
                let tls = tls.clone();
                std::thread::spawn(move || {
                    let stream = stream.unwrap();
                    let mut stream: Box<dyn Duplex> = match tls {
                        Some(tls) => Box::new(rustls::StreamOwned::new(
                            rustls::ServerConnection::new(tls).unwrap(),
                            stream,
                        )),
                        None => Box::new(stream),
                    };
                    // A readiness probe connects and sends nothing.
                    let Some(body) = read_request(&mut stream) else {
                        return;
                    };
                    requests.lock().unwrap().push(body.clone());
                    most.fetch_max(running.fetch_add(1, Ordering::AcqRel) + 1, Ordering::AcqRel);
                    let (status, reply) = answer(&body);
                    running.fetch_sub(1, Ordering::AcqRel);
                    let answered = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nLocation: /elsewhere\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = stream.write_all(answered.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        falcone
    }

    /// Grants every name the value `values` holds for the tenant of a verified credential.
    fn holding(values: Values) -> Self {
        Self::new(held(values))
    }

    fn endpoint(&self) -> String {
        format!("http://{}/grant", self.address)
    }
}

fn held(values: Values) -> impl Fn(&Value) -> (u16, String) + Send + Sync + 'static {
    move |request| {
        let Some(claims) = request["credential"].as_str().and_then(verify) else {
            return (403, DENIED.to_owned());
        };
        let key = (
            claims["tenant"].as_str().unwrap().to_owned(),
            request["secret_ref"].as_str().unwrap().to_owned(),
        );
        match values.lock().unwrap().get(&key) {
            Some(value) => grant(value),
            None => (403, DENIED.to_owned()),
        }
    }
}

trait Duplex: Read + Write {}
impl<S: Read + Write> Duplex for S {}

fn grant(value: &str) -> (u16, String) {
    (200, json!({"value": value, "version": "3"}).to_string())
}

fn read_request(stream: &mut dyn Duplex) -> Option<Value> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..at]).into_owned();
            assert!(head.starts_with("POST /grant HTTP/1.1\r\n"), "{head}");
            // The signed credential in the body is the only authentication.
            assert!(
                !head.to_ascii_lowercase().contains("authorization"),
                "{head}"
            );
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            if bytes.len() >= at + 4 + length {
                return Some(serde_json::from_slice(&bytes[at + 4..]).unwrap());
            }
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => bytes.extend_from_slice(&chunk[..n]),
            _ => {
                assert!(bytes.is_empty(), "the request ended early");
                return None;
            }
        }
    }
}

// --- worker ---------------------------------------------------------------------------------

#[derive(Default)]
struct World {
    artifacts: Mutex<HashMap<String, Vec<u8>>>,
    usage: Mutex<Vec<String>>,
}

struct Denied;
impl Bindings for Denied {
    fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
        Err(HostError::Denied)
    }
}

impl Platform for World {
    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
        self.artifacts
            .lock()
            .unwrap()
            .get(digest)
            .cloned()
            .ok_or(Unavailable::NotFound)
    }
    fn verify_artifact(&self, revision: &str, digest: &str, raw: &[u8]) -> bool {
        falcone_serverless_worker::artifact_signature::verify(
            &artifact_root(),
            &artifact_evidence(digest),
            revision,
            digest,
            raw,
        )
    }
    fn usage(&self, fact: &falcone_serverless_worker::server::usage::AttemptUsage) {
        self.usage
            .lock()
            .unwrap()
            .push(serde_json::to_string(fact).unwrap());
    }
    fn bind(&self, _: &Context, _: Secret) -> Result<Arc<dyn Bindings>, Unavailable> {
        Ok(Arc::new(Denied))
    }
}

const TENANT: &str = "tenant-credential-canary";

struct Worker {
    server: Server,
    world: Arc<World>,
    directory: std::path::PathBuf,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

impl Worker {
    fn new(endpoint: Option<String>) -> Self {
        Self::of_tenant(endpoint, TENANT)
    }

    fn of_tenant(endpoint: Option<String>, tenant: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "workspace-secrets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::AcqRel)
        ));
        let any = "127.0.0.1:0".parse().unwrap();
        let mut config = ServerConfig::new(
            any,
            any,
            4,
            Ceilings {
                max_memory_bytes: 128 * 1024 * 1024,
                max_wall_clock_ms: 60_000,
            },
            directory.clone(),
            sibling(
                "EXECUTE_API_COMPILER",
                env!("CARGO_BIN_EXE_artifact-compile-child"),
            ),
        );
        let mut identity = identity::local_policy();
        identity.tenant = tenant.into();
        config.service_identity = Some(identity);
        config.secrets_endpoint = endpoint.map(|url| SecretsEndpoint::parse(&url).unwrap());
        let world = Arc::new(World::default());
        Self {
            server: Server::start(config, world.clone()).unwrap(),
            world,
            directory,
        }
    }

    fn add(&self, bytes: &[u8]) -> String {
        let digest = format!("sha256:{:x}", Sha256::digest(bytes));
        self.world
            .artifacts
            .lock()
            .unwrap()
            .insert(digest.clone(), bytes.to_vec());
        digest
    }

    fn post(&self, body: &Value) -> Reply2 {
        post(
            self.server.execute_addr(),
            "/v1/execute",
            body.to_string().as_bytes(),
        )
    }
}

/// An execute message that names `names`.
fn request(digest: &str, names: &[&str]) -> Value {
    let mut body = Spec::new(digest)
        .with(|s| s.imports = vec!["logging", "secrets"])
        .request();
    let refs: Vec<Value> = names.iter().map(|name| json!({"name": name})).collect();
    body["secrets"] = json!({"version": "1", "refs": refs});
    let now = unix_now();
    body["credential"]["aud"] = json!("falcone-host-capabilities");
    body["credential"]["iat"] = json!(now);
    body["credential"]["exp"] = json!(now + 300);
    signed(body)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

type Values = Arc<Mutex<HashMap<(String, String), String>>>;

fn values(entries: &[(&str, &str, &str)]) -> Values {
    Arc::new(Mutex::new(
        entries
            .iter()
            .map(|(tenant, name, value)| {
                (
                    ((*tenant).to_owned(), (*name).to_owned()),
                    (*value).to_owned(),
                )
            })
            .collect(),
    ))
}

fn body_of(reply: &Reply2) -> Value {
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.json()["result"]["body"].clone()
}

// --- acceptance -----------------------------------------------------------------------------

#[test]
fn a_function_reads_its_secret_and_another_name_is_denied() {
    let falcone = Falcone::holding(values(&[
        (TENANT, "API_KEY", VALUE),
        (TENANT, "OTHER", "another-value-of-the-workspace"),
    ]));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Spell));
    let sent = request(&digest, &["API_KEY"]);
    assert_eq!(body_of(&worker.post(&sent)), spelled(VALUE).as_str());
    // Exactly the signed credential as received and the name.
    assert_eq!(
        *falcone.requests.lock().unwrap(),
        [json!({"credential": sent["signed_credential"], "secret_ref": "API_KEY"})]
    );
    // A name of the workspace that this revision does not name is never fetched or read.
    let other = worker.add(&reader("OTHER", Mode::Spell));
    assert_eq!(
        body_of(&worker.post(&request(&other, &["API_KEY"]))),
        "denied"
    );
    let mut none = request(&other, &["API_KEY"]);
    none.as_object_mut().unwrap().remove("secrets");
    assert_eq!(body_of(&worker.post(&none)), "denied");
    assert_eq!(falcone.requests.lock().unwrap().len(), 2);
}

#[test]
fn a_printed_returned_or_raised_value_is_shown_redacted() {
    let falcone = Falcone::holding(values(&[(TENANT, "API_KEY", VALUE)]));
    let worker = Worker::new(Some(falcone.endpoint()));
    let echo = worker.add(&reader("API_KEY", Mode::Echo));
    let reply = worker.post(&request(&echo, &["API_KEY"]));
    assert_eq!(body_of(&reply), "[REDACTED]");
    assert_eq!(reply.json()["logs"], json!(["info [REDACTED]"]));
    let raise = worker.add(&reader("API_KEY", Mode::Raise));
    let reply = worker.post(&request(&raise, &["API_KEY"]));
    assert_eq!(code(&reply).2, "handler_failed");
    assert_eq!(reply.json()["logs"], json!(["handler error: [REDACTED]"]));
    for usage in worker.world.usage.lock().unwrap().iter() {
        assert!(!usage.contains("marker"), "{usage}");
    }
}

#[test]
fn a_multi_line_value_of_short_lines_printed_line_by_line_is_redacted() {
    // The records the Python wrapper's test sees `print(value)` emit.
    let printed: Value =
        serde_json::from_str(include_str!("fixtures/multiline-secret-print.json")).unwrap();
    let value = printed["value"].as_str().unwrap();
    let falcone = Falcone::holding(values(&[(TENANT, "API_KEY", value)]));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Print));
    let reply = worker.post(&request(&digest, &["API_KEY"]));
    assert_eq!(body_of(&reply), "");
    let records = printed["records"].as_array().unwrap().len();
    assert_eq!(
        reply.json()["logs"],
        json!(vec!["info [REDACTED]"; records])
    );
}

#[test]
fn a_changed_value_is_used_by_the_next_call_of_the_same_build() {
    let held = values(&[(TENANT, "API_KEY", VALUE)]);
    let falcone = Falcone::holding(held.clone());
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Spell));
    for value in [VALUE, "second-value-after-the-change"] {
        held.lock()
            .unwrap()
            .insert((TENANT.into(), "API_KEY".into()), value.into());
        let reply = worker.post(&request(&digest, &["API_KEY"]));
        assert_eq!(body_of(&reply), spelled(value).as_str());
    }
}

#[test]
fn attempts_of_two_tenants_at_once_never_see_each_others_values() {
    let tenants = [
        ("tenant-one", "value-of-the-first-tenant"),
        ("tenant-two", "value-of-the-second-tenant"),
    ];
    let held = values(&[
        (tenants[0].0, "API_KEY", tenants[0].1),
        (tenants[1].0, "API_KEY", tenants[1].1),
    ]);
    // Neither is answered before both have asked, so the two attempts overlap.
    let both = Arc::new(Barrier::new(2));
    let answer = self::held(held);
    let falcone = Falcone::new(move |request| {
        both.wait();
        answer(request)
    });
    std::thread::scope(|scope| {
        for (tenant, value) in tenants {
            let endpoint = falcone.endpoint();
            scope.spawn(move || {
                let worker = Worker::of_tenant(Some(endpoint), tenant);
                let digest = worker.add(&reader("API_KEY", Mode::Spell));
                for _ in 0..3 {
                    let mut body = request(&digest, &["API_KEY"]);
                    body["credential"]["tenant"] = json!(tenant);
                    let body = signed(body);
                    assert_eq!(body_of(&worker.post(&body)), spelled(value).as_str());
                }
            });
        }
    });
}

#[test]
fn an_expired_or_wrong_audience_credential_is_never_sent() {
    let falcone = Falcone::holding(values(&[(TENANT, "API_KEY", VALUE)]));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Spell));
    let now = unix_now();
    for (claim, value) in [
        ("aud", json!("falcone-internal")),
        ("exp", json!(now - 1)),
        ("exp", json!(now + 3600)),
        ("iat", json!(now + 60)),
    ] {
        let mut body = request(&digest, &["API_KEY"]);
        body["credential"][claim] = value;
        assert_unavailable(&worker.post(&signed(body)));
    }
    assert!(falcone.requests.lock().unwrap().is_empty());
}

#[test]
fn falcone_grants_only_to_a_signed_credential_it_verifies() {
    let falcone = Falcone::holding(values(&[(TENANT, "API_KEY", VALUE)]));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Spell));
    let valid = request(&digest, &["API_KEY"]);
    assert_eq!(body_of(&worker.post(&valid)), spelled(VALUE).as_str());
    // The signed form differs from claims the worker itself would accept.
    let claims = |claim: &str, value: Value| {
        let mut claims = valid["credential"].clone();
        claims[claim] = value;
        sign(&claims)
    };
    let token = valid["signed_credential"].as_str().unwrap();
    let (input, signature) = token.rsplit_once('.').unwrap();
    let other = claims("tenant", json!("tenant-other"));
    let altered = format!("{}.{signature}", other.rsplit_once('.').unwrap().0);
    assert_ne!(altered, token);
    let flipped = if signature.starts_with('A') { "B" } else { "A" };
    let refused = [
        ("altered claims", altered),
        (
            "altered signature",
            format!("{input}.{flipped}{}", &signature[1..]),
        ),
        ("expired", claims("exp", json!(unix_now() - 1))),
        ("other audience", claims("aud", json!("falcone-internal"))),
        ("not a token", "unsigned".to_owned()),
    ];
    for (case, token) in &refused {
        let mut body = request(&digest, &["API_KEY"]);
        body["signed_credential"] = json!(token);
        assert_unavailable(&worker.post(&body));
        let sent = falcone.requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(sent["credential"], token.as_str(), "{case}");
    }
    assert_eq!(falcone.requests.lock().unwrap().len(), 1 + refused.len());
    // Without the signed form nothing is sent.
    let mut unsigned = request(&digest, &["API_KEY"]);
    unsigned
        .as_object_mut()
        .unwrap()
        .remove("signed_credential");
    assert_unavailable(&worker.post(&unsigned));
    assert_eq!(falcone.requests.lock().unwrap().len(), 1 + refused.len());
}

/// The one refusal: no guest code ran, and nothing says which name or why.
fn assert_unavailable(reply: &Reply2) {
    assert_eq!(
        code(reply),
        (
            503,
            "SECRET_UNAVAILABLE".into(),
            "secret_unavailable".into()
        )
    );
    let result = reply.json();
    assert_eq!(result["class"], "retryable");
    assert_eq!(result["logs"], json!([]));
    assert_eq!(
        result["result"],
        json!({"status": 503, "code": "SECRET_UNAVAILABLE",
               "message": "A secret of this function is not available.",
               "detail": {"reason": "secret_unavailable"}, "retryable": true})
    );
    assert!(!String::from_utf8_lossy(&reply.body).contains("API_KEY"));
}

#[test]
fn an_unreachable_or_refusing_falcone_fails_before_guest_code_runs() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/grant", listener.local_addr().unwrap())
    };
    let call = |endpoint: Option<String>, names: &[&str]| {
        let worker = Worker::new(endpoint);
        let digest = worker.add(&reader("API_KEY", Mode::Echo));
        worker.post(&request(&digest, names))
    };
    // No setting, and nothing listening.
    assert_unavailable(&call(None, &["API_KEY"]));
    assert_unavailable(&call(Some(closed), &["API_KEY"]));
    let large = "x".repeat(64 * 1024);
    for (status, reply) in [
        (403, DENIED.to_owned()),
        (500, grant(VALUE).1),
        (201, grant(VALUE).1),
        (302, String::new()),
        (200, "not json".to_owned()),
        (200, json!({"value": VALUE}).to_string()),
        (
            200,
            json!({"value": VALUE, "version": "3", "more": 1}).to_string(),
        ),
        // Seven characters, however many bytes: never passed on unredacted.
        (200, grant("ééééééé").1),
        (200, grant(&large).1),
    ] {
        let falcone = Falcone::new(move |_| (status, reply.clone()));
        assert_unavailable(&call(Some(falcone.endpoint()), &["API_KEY"]));
        // Redirects are not followed.
        assert_eq!(falcone.requests.lock().unwrap().len(), 1);
    }
    // One refused name of several fails the call.
    let falcone = Falcone::holding(values(&[(TENANT, "API_KEY", VALUE)]));
    assert_unavailable(&call(Some(falcone.endpoint()), &["API_KEY", "MISSING"]));
    // Eight characters are enough.
    let falcone = Falcone::new(|_| grant("éééééééé"));
    assert_eq!(
        body_of(&call(Some(falcone.endpoint()), &["API_KEY"])),
        "[REDACTED]"
    );
}

#[test]
fn a_pinned_version_is_granted_only_as_pinned() {
    let falcone = Falcone::new(|_| grant(VALUE));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Spell));
    let mut body = request(&digest, &["API_KEY"]);
    body["secrets"]["refs"][0]["version"] = json!("3");
    assert_eq!(body_of(&worker.post(&body)), spelled(VALUE).as_str());
    let mut body = request(&digest, &["API_KEY"]);
    body["secrets"]["refs"][0]["version"] = json!("2");
    assert_unavailable(&worker.post(&body));
    // The version is never sent.
    assert!(
        falcone
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|sent| sent.as_object().unwrap().len() == 2)
    );
}

#[test]
fn an_answer_that_takes_too_long_is_unavailable() {
    let falcone = Falcone::new(|_| {
        std::thread::sleep(Duration::from_secs(4));
        grant(VALUE)
    });
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Echo));
    let started = Instant::now();
    assert_unavailable(&worker.post(&request(&digest, &["API_KEY"])));
    assert!(started.elapsed() >= Duration::from_secs(2));
}

#[test]
fn at_most_sixteen_names_are_fetched_at_most_four_at_once() {
    let falcone = Falcone::new(|_| {
        std::thread::sleep(Duration::from_millis(50));
        grant(VALUE)
    });
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("N15", Mode::Spell));
    let names: Vec<String> = (0..17).map(|i| format!("N{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(
        body_of(&worker.post(&request(&digest, &names[..16]))),
        spelled(VALUE).as_str()
    );
    assert_eq!(falcone.requests.lock().unwrap().len(), 16);
    assert!(falcone.most_at_once.load(Ordering::Acquire) <= 4);
    let mut unknown_version = request(&digest, &names[..1]);
    unknown_version["secrets"]["version"] = json!("2");
    let mut value_sent = request(&digest, &names[..1]);
    value_sent["secrets"]["refs"][0]["value"] = json!(VALUE);
    let mut null = request(&digest, &names[..1]);
    null["secrets"] = Value::Null;
    for refused in [
        request(&digest, &names),
        request(&digest, &[]),
        request(&digest, &["N1", "N1"]),
        request(&digest, &[""]),
        request(&digest, &[&"n".repeat(257)]),
        unknown_version,
        value_sent,
        null,
    ] {
        let reply = worker.post(&refused);
        assert_eq!(code(&reply).1, "invalid_request", "{refused}");
        assert!(!String::from_utf8_lossy(&reply.body).contains("marker"));
    }
    assert_eq!(falcone.requests.lock().unwrap().len(), 16);
}

#[test]
fn a_read_counts_against_the_host_call_budget() {
    let falcone = Falcone::new(|_| grant(VALUE));
    let worker = Worker::new(Some(falcone.endpoint()));
    let digest = worker.add(&reader("API_KEY", Mode::Echo));
    let mut body = request(&digest, &["API_KEY"]);
    body["projection"]["budgets"]["max_host_calls"] = json!(1);
    assert_eq!(code(&worker.post(&body)).2, "host_call_budget_exceeded");
}

/// Runs `reader` in a host with a 1 KiB host-to-guest limit that holds `length` characters.
fn read_under_a_narrow_output_limit(length: usize) -> falcone_serverless_worker::host::Execution {
    use falcone_serverless_worker::artifact::supervisor::CompileLimits;
    use falcone_serverless_worker::cache::{CONTRACT_VERSION, Cache};
    use falcone_serverless_worker::host::{self, secrets::SecretValues};
    let limits = falcone_serverless_worker::limits::Limits::parse(
        &json!({
            "version": 1, "compiler_cpu_seconds": 120,
            "compiler_memory_bytes": 4294967296_u64, "guest_memory_bytes": 8388608,
            "guest_to_host_bytes": 1048576, "host_to_guest_bytes": 1024,
            "guest_deadline_ms": 30000, "host_call_deadline_ms": 5000,
            "termination_budget_ms": 500
        })
        .to_string(),
    )
    .unwrap();
    let directory = std::env::temp_dir().join(format!(
        "workspace-secrets-limit-{}-{length}",
        std::process::id()
    ));
    let compiler = sibling(
        "EXECUTE_API_COMPILER",
        env!("CARGO_BIN_EXE_artifact-compile-child"),
    );
    let mut cache = Cache::new(&directory, compiler).unwrap();
    let mut host = host::Host::with_limits(Context::default(), Arc::new(Denied), limits);
    let mut secrets = SecretValues::default();
    secrets.insert("API_KEY".into(), "k".repeat(length));
    host.set_secrets(secrets);
    let loaded = cache
        .compile(
            CONTRACT_VERSION,
            &reader("API_KEY", Mode::Spell),
            CompileLimits {
                input_bytes: 64 * 1024 * 1024,
                cpu_seconds: 120,
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: Instant::now() + Duration::from_secs(300),
            },
            &host.cancellation(),
        )
        .unwrap();
    let execution = host::execute(&loaded, host, b"{}");
    let _ = std::fs::remove_dir_all(directory);
    execution
}

#[test]
fn a_value_beyond_the_host_to_guest_limit_is_not_lowered() {
    use falcone_serverless_worker::host::outcome::InvocationOutcome;
    // Four bytes of contract overhead count too.
    let fits = read_under_a_narrow_output_limit(1020);
    assert_eq!(fits.outcome, InvocationOutcome::Success);
    assert!(fits.result.as_ref().unwrap().len() > 2040);
    for length in [1021, 2048] {
        let refused = read_under_a_narrow_output_limit(length);
        assert_eq!(refused.outcome, InvocationOutcome::BufferLimit, "{length}");
        let result = String::from_utf8_lossy(refused.result.as_deref().unwrap_or_default());
        assert!(!result.contains("k.k."), "{length}");
    }
}

// --- the worker binary ----------------------------------------------------------------------

/// The cluster service name the restricted pod gives its loopback.
const CLUSTER_NAME: &str = "falcone-double.svc";

/// A self-signed certificate for 127.0.0.1, in PEM, and the server that holds its key. The
/// key stays in memory.
fn certificate() -> (Vec<u8>, Arc<rustls::ServerConfig>) {
    let openssl = |arguments: &[&str], input: &[u8]| {
        let mut child = Command::new("openssl")
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "openssl {arguments:?}");
        output.stdout
    };
    let key = openssl(
        &["genpkey", "-algorithm", "ED25519", "-outform", "DER"],
        b"",
    );
    #[rustfmt::skip]
    let pem = openssl(
        &["req", "-new", "-x509", "-keyform", "DER", "-key", "/dev/stdin",
          "-subj", "/CN=falcone", "-addext", "subjectAltName=IP:127.0.0.1",
          "-addext", "basicConstraints=critical,CA:FALSE", "-days", "1"],
        &key,
    );
    let der = openssl(&["x509", "-outform", "DER"], &pem);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![der.into()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key).into(),
        )
        .unwrap();
    (pem, Arc::new(server))
}

struct Killed(std::process::Child);
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn files(directory: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push(path);
        }
    }
}

#[test]
fn no_value_reaches_the_cache_settings_metrics_or_output_of_the_worker() {
    let free_port = || {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let scratch =
        std::env::temp_dir().join(format!("workspace-secrets-bin-{}", std::process::id()));
    let (artifacts, roots, cache) = (
        scratch.join("artifacts"),
        scratch.join("trust-roots"),
        scratch.join("cache"),
    );
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::create_dir_all(&roots).unwrap();
    // The program takes a signed credential over TLS, or in the clear only to a cluster
    // service. The restricted pod names one for its own loopback (`hostAliases`); elsewhere
    // the double serves TLS with a certificate of this run that only the program trusts.
    let aliased = (CLUSTER_NAME, 80)
        .to_socket_addrs()
        .is_ok_and(|mut found| found.all(|address| address.ip().is_loopback()));
    let answer = held(values(&[(TENANT, "API_KEY", VALUE)]));
    let (falcone, endpoint, trusted) = if aliased {
        let falcone = Falcone::new(answer);
        let url = format!("http://{CLUSTER_NAME}:{}/grant", falcone.address.port());
        (falcone, url, None)
    } else {
        let (certificate, tls) = certificate();
        let trusted = scratch.join("falcone.pem");
        std::fs::write(&trusted, certificate).unwrap();
        let falcone = Falcone::serving(Some(tls), answer);
        let url = format!("https://{}/grant", falcone.address);
        (falcone, url, Some(trusted))
    };
    let mut digests = Vec::new();
    for mode in [Mode::Spell, Mode::Echo, Mode::Raise] {
        let bytes = reader("API_KEY", mode);
        let hex = format!("{:x}", Sha256::digest(&bytes));
        std::fs::write(artifacts.join(format!("{hex}.wasm")), bytes).unwrap();
        let digest = format!("sha256:{hex}");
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
        digests.push(digest);
    }
    let (execute, control, probe, metrics) = (free_port(), free_port(), free_port(), free_port());
    let config = scratch.join("worker.toml");
    std::fs::write(
        &config,
        format!(
            "version = 2\npool_id = \"pool-local\"\nfalcone_api_endpoint = \"https://api.invalid\"\n\
             falcone_dispatcher_endpoint = \"https://dispatcher.invalid\"\nlisten_port = {execute}\n\
             control_port = {control}\nprobe_port = {probe}\nmetrics_port = {metrics}\n\
             cache_path = \"{}\"\nartifact_path = \"{}\"\nartifact_trust_roots_path = \"{}\"\n\
             secrets_endpoint = \"{}\"\n{}",
            cache.display(),
            artifacts.display(),
            roots.display(),
            endpoint,
            identity::local_policy_toml()
        ),
    )
    .unwrap();
    let binary = sibling(
        "EXECUTE_API_WORKER",
        env!("CARGO_BIN_EXE_falcone-serverless-worker"),
    );
    let output = |name: &str| std::fs::File::create(scratch.join(name)).unwrap();
    let mut serve = std::process::Command::new(&binary);
    if let Some(trusted) = trusted {
        serve
            .env("SSL_CERT_FILE", trusted)
            .env_remove("SSL_CERT_DIR");
    }
    let worker = Killed(
        serve
            .arg("serve")
            .arg(&config)
            .env("RUST_BACKTRACE", "full")
            .stdin(std::process::Stdio::null())
            .stdout(output("stdout"))
            .stderr(output("stderr"))
            .spawn()
            .unwrap(),
    );
    let address: SocketAddr = format!("127.0.0.1:{execute}").parse().unwrap();
    let limit = Instant::now() + LONG;
    while TcpStream::connect(address).is_err() {
        assert!(Instant::now() < limit, "the worker never listened");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut tokens = Vec::new();
    for digest in &digests {
        let sent = request(digest, &["API_KEY"]);
        let token = sent["signed_credential"].as_str().unwrap().to_owned();
        let reply = post(address, "/v1/execute", sent.to_string().as_bytes());
        let text = String::from_utf8_lossy(&reply.body);
        assert!(!text.contains("marker-4f"), "{text}");
        assert!(!text.contains(token.rsplit('.').next().unwrap()), "{text}");
        tokens.push(token);
    }
    assert_eq!(falcone.requests.lock().unwrap().len(), 3);
    // A process that holds values is not dumpable, which also stops a `core_pattern` pipe: the
    // files of such a process belong to root. It writes no core file either.
    use std::os::unix::fs::MetadataExt;
    let owner = |path: String| std::fs::metadata(path).unwrap().uid();
    assert_eq!(owner(format!("/proc/{}/environ", worker.0.id())), 0);
    if owner("/proc/self/environ".into()) != 0 {
        assert!(std::fs::File::open(format!("/proc/{}/mem", worker.0.id())).is_err());
    }
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", worker.0.id())).unwrap();
    let core = limits
        .lines()
        .find(|line| line.starts_with("Max core file size"))
        .unwrap();
    assert_eq!(core.split_whitespace().nth(4), Some("0"), "{core}");
    let mut scrape = connect(format!("127.0.0.1:{metrics}").parse().unwrap());
    scrape
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: worker\r\n\r\n")
        .unwrap();
    let mut scraped = Vec::new();
    scrape.read_to_end(&mut scraped).unwrap();
    assert!(!scraped.is_empty());
    let settings = std::process::Command::new(&binary)
        .arg("--check-config")
        .arg(&config)
        .output()
        .unwrap();
    assert!(settings.status.success());
    drop(worker);
    let mut written = Vec::new();
    files(&scratch, &mut written);
    assert!(written.iter().any(|path| path.starts_with(&cache)));
    let mut searched: Vec<Vec<u8>> = written
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    searched.extend([scraped, settings.stdout, settings.stderr]);
    // The value, and the signature of each signed credential.
    let mut markers = vec!["marker-4f"];
    markers.extend(tokens.iter().map(|token| token.rsplit('.').next().unwrap()));
    for bytes in searched {
        for marker in &markers {
            let marker = marker.as_bytes();
            assert!(!bytes.windows(marker.len()).any(|window| window == marker));
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
}
