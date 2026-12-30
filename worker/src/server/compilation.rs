//! Worker-owned, serialized compilation shared by digest and independent of callers.
use super::{Component, Shared, supervise, sweep, warmup};
use crate::artifact::supervisor::CompileLimits;
use crate::cache::{Cache, Loaded};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type Result = std::result::Result<Loaded, &'static str>;
const MAX_BACKGROUND_ATTEMPTS: usize = 3;
const SCAN_INTERVAL: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

// Waiters own the result, so the registry need not retain native components. This
// also shares fresh output with current waiters when the disk cache is disabled.
#[derive(Default)]
pub(super) struct Ticket {
    result: Mutex<Option<Result>>,
    changed: Condvar,
}
struct Entry {
    ticket: Arc<Ticket>,
    attempts: usize,
    retry_at: Option<Instant>,
}
pub(super) struct Registry {
    state: Mutex<State>,
    changed: Condvar,
    max_pending: usize,
}
#[derive(Default)]
struct State {
    closed: bool,
    entries: HashMap<String, Entry>,
    queue: VecDeque<(String, Vec<u8>)>,
    /// Cache keys of the digests this process compiled or loaded. Entries written by an
    /// earlier process never authenticate, so files alone do not show what is prepared.
    ready: HashMap<String, String>,
    /// Components the scan could not authenticate, with the stamp it saw and the reason.
    rejected: HashMap<String, Rejected>,
}
struct Rejected {
    stamp: Option<String>,
    retry_at: Instant,
    reason: &'static str,
}

/// Failures of the component itself: compiling the same bytes again cannot succeed.
fn deterministic(code: &str) -> bool {
    matches!(
        code,
        "invalid_module"
            | "precompiled_rejected"
            | "undeclared_import"
            | "unsupported_feature"
            | "compile_size_limit_exceeded"
            | "unsupported_string_encoding"
            | "missing_handler_export"
            | "invalid_handler_signature"
    )
}

impl Registry {
    pub fn new(max_pending: usize) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            max_pending,
        }
    }

    pub fn enqueue(
        &self,
        digest: String,
        bytes: Vec<u8>,
    ) -> std::result::Result<Arc<Ticket>, &'static str> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err("compile_cancelled");
        }
        let mut attempts = 0;
        if let Some(entry) = state.entries.get(&digest) {
            if entry.retry_at.is_none_or(|at| Instant::now() < at) {
                return Ok(entry.ticket.clone());
            }
            attempts = entry.attempts;
        }
        if Self::pending_in(&state) >= self.max_pending {
            return Err("queue_full");
        }
        let ticket = Arc::new(Ticket::default());
        state.entries.insert(
            digest.clone(),
            Entry {
                ticket: ticket.clone(),
                attempts: attempts.saturating_add(1),
                retry_at: None,
            },
        );
        state.queue.push_back((digest, bytes));
        self.changed.notify_all();
        Ok(ticket)
    }

    fn pending_in(state: &State) -> usize {
        state
            .entries
            .values()
            .filter(|entry| entry.ticket.result.lock().unwrap().is_none())
            .count()
    }

    pub fn pending(&self) -> usize {
        Self::pending_in(&self.state.lock().unwrap())
    }

    /// Runs `action` only while `digest` is neither queued nor compiling; it cannot be
    /// enqueued until `action` returns.
    pub(super) fn while_idle(&self, digest: &str, action: &mut dyn FnMut()) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let compiling = state
            .entries
            .get(digest)
            .is_some_and(|entry| entry.ticket.result.lock().unwrap().is_none());
        if !compiling {
            action();
        }
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.queue.clear();
        for entry in state.entries.values() {
            let mut result = entry.ticket.result.lock().unwrap();
            if result.is_none() {
                *result = Some(Err("compile_cancelled"));
            }
            entry.ticket.changed.notify_all();
        }
        self.changed.notify_all();
    }

    fn finish(&self, digest: &str, result: Result) {
        let mut state = self.state.lock().unwrap();
        let entry = state.entries.get_mut(digest).unwrap();
        let prepared = result.as_ref().ok().map(|loaded| loaded.key.clone());
        // Validation rejections are deterministic. Resource, child and platform
        // failures may recover at a capped, growing backoff.
        if let Err(code) = &result
            && !deterministic(code)
        {
            let delay = RETRY_DELAY.saturating_mul(1 << entry.attempts.saturating_sub(1).min(6));
            entry.retry_at = Some(Instant::now() + delay.min(MAX_RETRY_DELAY));
        }
        *entry.ticket.result.lock().unwrap() = Some(result);
        entry.ticket.changed.notify_all();
        if let Some(key) = prepared {
            state.entries.remove(digest);
            state.ready.insert(digest.to_owned(), key);
        }
    }
}

impl Ticket {
    pub fn wait(
        &self,
        until: Instant,
        cancel: &AtomicBool,
    ) -> std::result::Result<Result, supervise::Left> {
        let mut result = self.result.lock().unwrap();
        loop {
            if let Some(left) = supervise::expired(until, cancel) {
                return Err(left);
            }
            if let Some(result) = &*result {
                return Ok(result.clone());
            }
            result = self
                .changed
                .wait_timeout(result, Duration::from_millis(5))
                .unwrap()
                .0;
        }
    }
}

/// The answer to a component status request. It reads the registry and file metadata only:
/// it enqueues nothing and waits for no compilation.
pub(super) fn status(shared: &Shared, digests: &[String]) -> Vec<u8> {
    let cache = shared.cache();
    let components: Vec<_> = digests
        .iter()
        .map(|digest| {
            let (state, reason) = state_of(shared, &cache, digest);
            let mut component = serde_json::json!({"digest": digest, "state": state});
            if let Some(reason) = reason {
                component["reason"] = reason.into();
            }
            component
        })
        .collect();
    serde_json::json!({"version": "1", "type": "component_status", "components": components})
        .to_string()
        .into_bytes()
}

pub(super) fn state_of(
    shared: &Shared,
    cache: &Cache,
    digest: &str,
) -> (&'static str, Option<&'static str>) {
    match shared.platform.component(digest) {
        Component::Missing => return ("unknown", None),
        Component::Invalid => return ("failed", Some("artifact_signature_invalid")),
        Component::Present => {}
    }
    // Without a cache nothing is ever prepared, and the scan does not run.
    if !cache.enabled() {
        return ("unknown", None);
    }
    // Read before locking: a changed stamp means the scan has yet to look again.
    let stamp = shared.platform.preparation_stamp(digest);
    let state = shared.compilations.state.lock().unwrap();
    if state
        .ready
        .get(digest)
        .is_some_and(|key| cache.contains(key))
    {
        return ("ready", None);
    }
    if let Some(rejected) = state.rejected.get(digest)
        && rejected.stamp == stamp
    {
        return ("failed", Some(rejected.reason));
    }
    if let Some(entry) = state.entries.get(digest)
        && let Some(Err(code)) = &*entry.ticket.result.lock().unwrap()
    {
        if deterministic(code) {
            return ("failed", Some("artifact_rejected"));
        }
        if entry.attempts >= MAX_BACKGROUND_ATTEMPTS {
            return ("failed", Some("compile_failed"));
        }
    }
    ("preparing", None)
}

pub(super) fn work(shared: Arc<Shared>) {
    let mut seen = HashSet::<String>::new();
    let mut next_scan = Instant::now();
    let mut next_sweep = Instant::now();
    let mut stamps = HashMap::<String, Option<String>>::new();
    let mut sweeper = sweep::sweeper(&shared);
    warmup::first_scan(&shared);
    while !shared.stop.load(Ordering::Acquire) {
        // Due whether or not compilations are queued, which steady requests can keep true.
        // Also with the cache disabled: an earlier process may have left entries.
        if Instant::now() >= next_sweep {
            next_sweep = Instant::now() + SCAN_INTERVAL;
            sweep::run(&shared, &mut sweeper);
            #[cfg(any(test, feature = "qualification-hooks"))]
            shared.hooks.sweeps.fetch_add(1, Ordering::AcqRel);
        }
        let next = shared.compilations.state.lock().unwrap().queue.pop_front();
        if let Some((digest, bytes)) = next {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let limits = CompileLimits {
                    input_bytes: 64 * 1024 * 1024,
                    cpu_seconds: 120,
                    memory_bytes: 4 * 1024 * 1024 * 1024,
                    wall_clock_deadline: Instant::now() + Duration::from_secs(120),
                };
                shared
                    .cache()
                    .prepare(&bytes, limits, &shared.stop)
                    .map_err(|error| error.code)
            }))
            .unwrap_or(Err("internal_error"));
            shared.compilations.finish(&digest, result);
        } else if Instant::now() >= next_scan {
            next_scan = Instant::now() + SCAN_INTERVAL;
            if !shared.cache().enabled() {
                continue;
            }
            {
                let cache = shared.cache();
                let mut state = shared.compilations.state.lock().unwrap();
                seen.retain(|digest| {
                    // Successful preparation needs no retry, even if evidence changes.
                    // Every invocation still verifies its current evidence independently.
                    // Only a cache entry that is gone is prepared again.
                    if !state.entries.contains_key(digest) {
                        let cached = state.ready.get(digest).is_some_and(|k| cache.contains(k));
                        if !cached {
                            state.ready.remove(digest);
                        }
                        return cached;
                    }
                    let stamp = stamps.get_mut(digest).unwrap();
                    let current = shared.platform.preparation_stamp(digest);
                    if *stamp != current {
                        *stamp = current;
                        if state
                            .entries
                            .get(digest)
                            .is_some_and(|entry| entry.ticket.result.lock().unwrap().is_some())
                        {
                            state.entries.remove(digest);
                        }
                        return false;
                    }
                    state.entries.get(digest).is_none_or(|entry| {
                        entry.attempts >= MAX_BACKGROUND_ATTEMPTS
                            || entry.retry_at.is_none_or(|at| Instant::now() < at)
                    })
                });
            }
            // Failed reads and verification are retried: sync publishes the signature
            // before the component, and trust roots can arrive later as well.
            let mut candidates = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shared.platform.preparation_candidates(&seen)
            }))
            .unwrap_or_default();
            // Without a wait there is no first-scan order and the platform's order stays.
            candidates.sort_by_cached_key(|(_, digest)| shared.warmup.position(digest));
            for (revision, digest) in candidates {
                if shared.stop.load(Ordering::Acquire) || shared.compilations.pending() != 0 {
                    break;
                }
                if seen.contains(&digest) {
                    continue;
                }
                let stamp = shared.platform.preparation_stamp(&digest);
                if shared
                    .compilations
                    .state
                    .lock()
                    .unwrap()
                    .rejected
                    .get(&digest)
                    .is_some_and(|previous| {
                        previous.stamp == stamp
                            && (stamp.is_some() || Instant::now() < previous.retry_at)
                    })
                {
                    continue;
                }
                let mut verified = false;
                let mut reason = "artifact_signature_invalid";
                let prepared =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        match shared.platform.artifact(&digest) {
                            Ok(bytes)
                                if shared.platform.verify_artifact(&revision, &digest, &bytes) =>
                            {
                                verified = true;
                                shared.compilations.enqueue(digest.clone(), bytes).is_ok()
                            }
                            Ok(_) => false,
                            Err(_) => {
                                reason = "artifact_unavailable";
                                false
                            }
                        }
                    }))
                    .unwrap_or(false);
                if prepared {
                    stamps.insert(digest.clone(), stamp);
                    shared
                        .compilations
                        .state
                        .lock()
                        .unwrap()
                        .rejected
                        .remove(&digest);
                    seen.insert(digest);
                    // Drain this compilation before reading another artifact.
                    next_scan = Instant::now() + SCAN_INTERVAL;
                    break;
                } else if !verified {
                    let rejected = Rejected {
                        stamp,
                        retry_at: Instant::now() + MAX_RETRY_DELAY,
                        reason,
                    };
                    let mut state = shared.compilations.state.lock().unwrap();
                    state.rejected.insert(digest, rejected);
                }
            }
            #[cfg(any(test, feature = "qualification-hooks"))]
            shared
                .hooks
                .preparation_scans
                .fetch_add(1, Ordering::AcqRel);
        } else {
            let state = shared.compilations.state.lock().unwrap();
            if state.queue.is_empty() {
                // The short shutdown poll does no directory IO. Enqueue wakes us immediately.
                let _ = shared
                    .compilations
                    .changed
                    .wait_timeout(
                        state,
                        next_scan
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(100)),
                    )
                    .unwrap();
            }
        }
    }
    shared.compilations.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_failures_recover_after_more_than_three_attempts() {
        let registry = Registry::new(1);
        let digest = "digest".to_owned();
        for attempt in 1..=5 {
            let ticket = registry.enqueue(digest.clone(), vec![]).unwrap();
            registry.state.lock().unwrap().queue.pop_front();
            registry.finish(&digest, Err("compile_cpu_limit_exceeded"));
            let same = registry.enqueue(digest.clone(), vec![]).unwrap();
            assert!(Arc::ptr_eq(&ticket, &same));
            assert_eq!(registry.pending(), 0);
            let mut state = registry.state.lock().unwrap();
            let entry = state.entries.get_mut(&digest).unwrap();
            assert_eq!(entry.attempts, attempt);
            assert!(entry.retry_at.unwrap() > Instant::now());
            entry.retry_at = Some(Instant::now());
        }
        let recovered = registry.enqueue(digest.clone(), vec![]).unwrap();
        registry.state.lock().unwrap().queue.pop_front();
        assert!(Arc::ptr_eq(
            &recovered,
            &registry.state.lock().unwrap().entries[&digest].ticket
        ));
        assert_eq!(registry.state.lock().unwrap().entries[&digest].attempts, 6);
    }

    #[test]
    fn queue_capacity_allows_joiners_and_shutdown_answers_queued_tickets() {
        let registry = Registry::new(2);
        let first = registry.enqueue("first".into(), vec![]).unwrap();
        let second = registry.enqueue("second".into(), vec![]).unwrap();
        assert!(registry.enqueue("third".into(), vec![]).is_err());
        assert!(Arc::ptr_eq(
            &first,
            &registry.enqueue("first".into(), vec![]).unwrap()
        ));
        registry.state.lock().unwrap().queue.pop_front();
        registry.close();
        for ticket in [first, second] {
            assert!(matches!(
                ticket.wait(Instant::now() + RETRY_DELAY, &AtomicBool::new(false)),
                Ok(Err("compile_cancelled"))
            ));
        }
        assert!(matches!(
            registry.enqueue("later".into(), vec![]),
            Err("compile_cancelled")
        ));
    }

    #[test]
    fn invalid_components_are_not_retried() {
        let registry = Registry::new(1);
        let ticket = registry.enqueue("digest".into(), vec![]).unwrap();
        registry.state.lock().unwrap().queue.pop_front();
        registry.finish("digest", Err("invalid_module"));
        assert!(Arc::ptr_eq(
            &ticket,
            &registry.enqueue("digest".into(), vec![]).unwrap()
        ));
        assert!(registry.state.lock().unwrap().queue.is_empty());
    }
}
