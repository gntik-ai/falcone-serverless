//! `falcone:host/clock` (issue #562), called by a hand-written component: its readings, its
//! accounting and the refusal of every other clock. Source builds are covered by
//! `function_builder_runtime`.
use falcone_serverless_worker::{
    artifact,
    host::{self, Bindings, Context, Host, HostError, Operation, Reply},
};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct NoCapability;
impl Bindings for NoCapability {
    fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
        panic!("the clock needs no binding")
    }
}

#[derive(Debug, wasmtime::component::ComponentType, wasmtime::component::Lift)]
#[component(variant)]
enum HandlerError {
    #[component(name = "invalid-input")]
    InvalidInput(String),
    #[component(name = "failed")]
    Failed(String),
}

/// The handler reads `utc` once and `steady` twice and returns the three as little-endian u64.
fn reader() -> Vec<u8> {
    wat::parse_str(
        r#"(component
  (import "falcone:host/clock@0.2.0" (instance $clock
    (type $kind-type (enum "utc" "steady"))
    (export "clock-kind" (type $kind (eq $kind-type)))
    (export "now" (func (param "kind" $kind) (result u64)))))
  (type $bytes (list u8))
  (type $error (variant (case "invalid-input" string) (case "failed" string)))
  (type $result (result $bytes (error $error)))
  (type $handle (func (param "params" $bytes) (result $result)))
  (alias export $clock "now" (func $now))
  (core func $now (canon lower (func $now)))
  (core module $guest
    (import "host" "now" (func $now (param i32) (result i64)))
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024))
    (func (export "handle") (param i32 i32) (result i32)
      (i64.store (i32.const 64) (call $now (i32.const 0)))
      (i64.store (i32.const 72) (call $now (i32.const 1)))
      (i64.store (i32.const 80) (call $now (i32.const 1)))
      (i32.store (i32.const 4) (i32.const 64))
      (i32.store (i32.const 8) (i32.const 24))
      (i32.const 0)))
  (core instance $host (export "now" (func $now)))
  (core instance $guest (instantiate $guest (with "host" (instance $host))))
  (func $handle (type $handle) (canon lift (core func $guest "handle")
    (memory $guest "memory") (realloc (func $guest "realloc")) string-encoding=utf8))
  (instance $handler (export "handler-error" (type $error)) (export "handle" (func $handle)))
  (export "falcone:host/handler@0.2.0" (instance $handler)))"#,
    )
    .unwrap()
}

fn millis() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// One invocation of a fresh instance under the given budget and deadline.
fn invoke(max_host_calls: u64, until: Instant) -> Result<[u64; 3], String> {
    let engine = wasmtime::Engine::default();
    let mut host = Host::new(Context::default(), Arc::new(NoCapability));
    host.set_max_host_calls(max_host_calls);
    host.set_until(until);
    let (mut store, instance) =
        host::instantiate(&engine, reader(), host).map_err(|error| format!("{error:#}"))?;
    let (_, interface) = instance
        .get_export(&mut store, None, artifact::validate::HANDLER_EXPORT)
        .unwrap();
    let (_, handle) = instance
        .get_export(&mut store, Some(&interface), "handle")
        .unwrap();
    let call = instance
        .get_typed_func::<(&[u8],), (Result<Vec<u8>, HandlerError>,)>(&mut store, handle)
        .unwrap();
    let (output,) = call
        .call(&mut store, (b"{}",))
        .map_err(|error| format!("{error:#}"))?;
    let bytes = match output {
        Ok(bytes) => bytes,
        Err(HandlerError::InvalidInput(message) | HandlerError::Failed(message)) => {
            panic!("the reader failed: {message}")
        }
    };
    assert_eq!(bytes.len(), 24);
    Ok(std::array::from_fn(|index| {
        u64::from_le_bytes(bytes[index * 8..][..8].try_into().unwrap())
    }))
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

#[test]
fn utc_is_the_hosts_and_the_steady_clock_never_goes_back() {
    let before = millis();
    let first = invoke(3, soon()).unwrap();
    assert!((before..=millis()).contains(&first[0]), "{first:?}");
    let pause = Duration::from_millis(50);
    std::thread::sleep(pause);
    let second = invoke(3, soon()).unwrap();
    assert!(second[0] > first[0], "{first:?} {second:?}");
    // Never zero, and one origin for the whole process: also across instances.
    assert!(first[1] > 0 && first[1] <= first[2], "{first:?}");
    assert!(
        second[1] - first[2] >= 49 && second[1] <= second[2],
        "{first:?} {second:?}"
    );
}

#[test]
fn each_reading_counts_against_the_host_call_budget_and_the_deadline() {
    let error = invoke(2, soon()).unwrap_err();
    assert!(error.contains("host-call-budget-exceeded"), "{error}");
    let error = invoke(3, Instant::now() - Duration::from_millis(1)).unwrap_err();
    assert!(error.contains("host-call-after-deadline"), "{error}");
}

#[test]
fn the_import_list_grows_by_the_one_clock_interface_only() {
    let component = |import: &str| {
        wat::parse_str(format!(
            r#"(component (type $host (instance)) (import "{import}" (instance (type $host))))"#
        ))
        .unwrap()
    };
    let clocks: Vec<_> = artifact::validate::ALLOWED_IMPORTS
        .iter()
        .filter(|name| name.contains("clock"))
        .collect();
    assert_eq!(clocks, [&"falcone:host/clock@0.2.0"]);
    assert!(host::import_allowed(
        "falcone:host/clock@0.2.0",
        &Context::default().grants
    ));
    for import in [
        "falcone:host/clock@0.1.0",
        "falcone:host/clock@0.3.0",
        "wasi:clocks/wall-clock@0.2.0",
        "wasi:clocks/monotonic-clock@0.2.0",
        "wasi:clocks/timezone@0.2.0",
    ] {
        assert!(!host::import_allowed(import, &Context::default().grants));
        let bytes = component(import);
        assert!(
            artifact::validate::validate(&bytes, bytes.len()).is_err(),
            "{import}"
        );
    }
}
