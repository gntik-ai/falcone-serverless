//! WAS-03 evidence schema and fresh-instance probes. No runtime policy changes.
use crate::host::{self, Bindings, Context, Grants, Host, HostError, Operation, Reply};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FIXTURE: &str = include_str!("was03/markers.wat");
pub const CASES: &[&str] = &[
    "sequential-same-tenant",
    "sequential-other-tenant",
    "concurrent-tenants",
    "after-trap",
    "after-memory-limit",
    "after-cancellation",
    "negative-control",
    "filesystem-unavailable",
    "worker-crash",
    "restricted-admission",
    "temporary-file-cleanup",
];

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResultKind {
    Passed,
    Failed,
    Unverified,
}

/// Deliberately excludes guest data, credentials, raw logs and error strings.
#[derive(Debug, Serialize)]
pub struct Evidence {
    pub case_id: String,
    pub result: ResultKind,
    pub cluster_version: Option<String>,
    pub namespace: String,
    pub worker_image: Option<String>,
    pub fixture_digests: std::collections::BTreeMap<String, String>,
    pub started_unix_ms: u128,
    pub finished_unix_ms: u128,
    pub recovery_ms: Option<u128>,
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub fn fixture_digests() -> std::collections::BTreeMap<String, String> {
    // Kept inside the production image's source boundary. Integration tests bind these
    // reviewed source digests to the checkout's actual WIT and API fixture definitions.
    let mut digests: std::collections::BTreeMap<String, String> =
        serde_json::from_str(include_str!("was03/digests.json")).unwrap();
    digests.insert(
        "markers.wat".into(),
        format!("sha256:{:x}", Sha256::digest(FIXTURE)),
    );
    digests
}

struct Binding {
    blocked: bool,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
    active: Arc<AtomicBool>,
}
impl Drop for Binding {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}
impl Bindings for Binding {
    fn call(&self, _: &Context, op: Operation) -> Result<Reply, HostError> {
        match op {
            Operation::Write { .. } if self.blocked => {
                if let Some(ready) = self.entered.lock().unwrap().take() {
                    ready.send(()).unwrap();
                }
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| HostError::Timeout)?;
                Err(HostError::Cancelled)
            }
            // A stale handle must never reach this binding in a fresh store.
            Operation::Read { .. } => Ok(Reply::Data(vec![139])),
            _ => Err(HostError::Denied),
        }
    }
}

fn context(tenant: &str) -> Context {
    Context {
        tenant: tenant.into(),
        grants: Grants {
            prefixes: vec!["objects/".into()],
            ..Default::default()
        },
        ..Default::default()
    }
}

type Guest = (
    wasmtime::Store<Host>,
    wasmtime::component::TypedFunc<(u32, u32), (u32,)>,
);
fn guest(engine: &wasmtime::Engine, tenant: &str, binding: Arc<dyn Bindings>) -> Guest {
    let (mut store, instance) = host::instantiate(
        engine,
        FIXTURE,
        Host::with_limits(
            context(tenant),
            binding,
            crate::limits::Limits::compatibility()
                .narrowed(crate::limits::Field::GuestMemoryBytes, 65536),
        ),
    )
    .unwrap();
    let run = instance
        .get_typed_func::<(u32, u32), (u32,)>(&mut store, "run")
        .unwrap();
    (store, run)
}
fn idle() -> Arc<dyn Bindings> {
    let (_, release) = mpsc::channel();
    Arc::new(Binding {
        blocked: false,
        entered: Mutex::new(None),
        release: Mutex::new(release),
        active: Arc::new(AtomicBool::new(true)),
    })
}
fn call(g: &mut Guest, mode: u32, stale: u32) -> Result<u32, wasmtime::Error> {
    let result = g.1.call(&mut g.0, (mode, stale))?.0;
    Ok(result)
}
fn fresh(engine: &wasmtime::Engine, tenant: &str, stale: u32) {
    let mut b = guest(engine, tenant, idle());
    assert_eq!(
        call(&mut b, 1, stale).unwrap(),
        0,
        "guest memory or global leaked"
    );
    assert!(
        call(&mut b, 2, stale).is_err(),
        "A's canonical handle was usable by B"
    );
}

/// Called in unit tests and, independently, inside the restricted cluster fixture pod.
pub fn case(id: &str) {
    let engine = wasmtime::Engine::default();
    match id {
        "sequential-same-tenant"
        | "sequential-other-tenant"
        | "after-trap"
        | "after-memory-limit" => {
            let mut a = guest(&engine, "a", idle());
            let handle = call(&mut a, 0, 0).unwrap();
            assert_ne!(call(&mut a, 1, 0).unwrap(), 0, "seed not observable");
            if id == "after-trap" {
                assert!(call(&mut a, 3, 0).is_err());
            }
            if id == "after-memory-limit" {
                assert!(call(&mut a, 4, 0).is_err());
                assert!(a.0.data().memory_limited());
            }
            drop(a);
            fresh(
                &engine,
                if id == "sequential-other-tenant" {
                    "b"
                } else {
                    "a"
                },
                handle,
            );
        }
        "negative-control" => {
            let mut reused = guest(&engine, "a", idle());
            let handle = call(&mut reused, 0, 0).unwrap();
            assert_ne!(call(&mut reused, 1, 0).unwrap(), 0);
            assert!(
                call(&mut reused, 2, handle).is_ok(),
                "reuse control must expose A's live handle"
            );
        }
        "concurrent-tenants" => {
            let barrier = Arc::new(std::sync::Barrier::new(2));
            std::thread::scope(|scope| {
                for tenant in ["a", "b"] {
                    let barrier = barrier.clone();
                    let engine = &engine;
                    scope.spawn(move || {
                        let mut a = guest(engine, tenant, idle());
                        let handle = call(&mut a, 0, 0).unwrap();
                        barrier.wait();
                        // Both seeded stores remain alive while the other tenant probes.
                        fresh(engine, if tenant == "a" { "b" } else { "a" }, handle);
                        assert_ne!(call(&mut a, 1, 0).unwrap(), 0);
                    });
                }
            });
        }
        "after-cancellation" => {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let active = Arc::new(AtomicBool::new(true));
            let binding = Arc::new(Binding {
                blocked: true,
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(release_rx),
                active: active.clone(),
            });
            let mut a = guest(&engine, "a", binding);
            let handle = call(&mut a, 0, 0).unwrap();
            let cancelled = a.0.data().cancellation();
            std::thread::scope(|scope| {
                let thread = scope.spawn(move || {
                    let result = call(&mut a, 5, 0);
                    assert!(matches!(
                        host::outcome::classify(a.0.data(), result.as_ref().map(|_| ())),
                        host::outcome::InvocationOutcome::Cancelled
                            | host::outcome::InvocationOutcome::Uncertain
                    ));
                    drop(a);
                });
                entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                cancelled.store(true, Ordering::Release);
                thread.join().unwrap();
                release_tx.send(()).unwrap();
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while active.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(
                !active.load(Ordering::Acquire),
                "cancelled binding still retained"
            );
            fresh(&engine, "a", handle);
        }
        "filesystem-unavailable" => {
            let fixture = "(component (import \"wasi:filesystem/types@0.2.0\" (instance)))";
            assert!(host::instantiate(&engine, fixture, Host::new(context("a"), idle())).is_err());
        }
        _ => panic!("unknown leakage case"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn probes_and_negative_control() {
        for id in &super::CASES[..8] {
            super::case(id);
        }
    }
}
