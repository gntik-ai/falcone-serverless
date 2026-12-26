//! Worker-owned, serialized compilation shared by digest and independent of callers.
use super::{Shared, supervise};
use crate::artifact::supervisor::CompileLimits;
use crate::cache::Loaded;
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
        let success = result.is_ok();
        if let Err(code) = &result {
            // Validation rejections are deterministic. Resource, child and platform
            // failures may recover at a capped, growing backoff.
            let deterministic = matches!(
                *code,
                "invalid_module"
                    | "precompiled_rejected"
                    | "undeclared_import"
                    | "unsupported_feature"
                    | "compile_size_limit_exceeded"
                    | "unsupported_string_encoding"
                    | "missing_handler_export"
                    | "invalid_handler_signature"
            );
            if !deterministic {
                let delay =
                    RETRY_DELAY.saturating_mul(1 << entry.attempts.saturating_sub(1).min(6));
                entry.retry_at = Some(Instant::now() + delay.min(MAX_RETRY_DELAY));
            }
        }
        *entry.ticket.result.lock().unwrap() = Some(result);
        entry.ticket.changed.notify_all();
        if success {
            state.entries.remove(digest);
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

pub(super) fn work(shared: Arc<Shared>) {
    let mut seen = HashSet::<String>::new();
    let mut next_scan = Instant::now();
    let mut rejected = HashMap::new();
    let mut background_attempts = HashMap::<String, (Option<String>, usize)>::new();
    while !shared.stop.load(Ordering::Acquire) {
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
                let mut state = shared.compilations.state.lock().unwrap();
                seen.retain(|digest| {
                    // Successful preparation needs no retry, even if evidence changes.
                    // Every invocation still verifies its current evidence independently.
                    if !state.entries.contains_key(digest) {
                        return true;
                    }
                    let (stamp, attempts) = background_attempts.get_mut(digest).unwrap();
                    let current = shared.platform.preparation_stamp(digest);
                    if *stamp != current {
                        *stamp = current;
                        *attempts = 0;
                        if state
                            .entries
                            .get(digest)
                            .is_some_and(|entry| entry.ticket.result.lock().unwrap().is_some())
                        {
                            state.entries.remove(digest);
                        }
                        return false;
                    }
                    *attempts >= MAX_BACKGROUND_ATTEMPTS
                        || state
                            .entries
                            .get(digest)
                            .is_none_or(|entry| entry.retry_at.is_none_or(|at| Instant::now() < at))
                });
            }
            // Failed reads and verification are retried: sync publishes the signature
            // before the component, and trust roots can arrive later as well.
            let candidates = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shared.platform.preparation_candidates(&seen)
            }))
            .unwrap_or_default();
            for (revision, digest) in candidates {
                if shared.stop.load(Ordering::Acquire) || shared.compilations.pending() != 0 {
                    break;
                }
                if seen.contains(&digest) {
                    continue;
                }
                let stamp = shared.platform.preparation_stamp(&digest);
                if rejected.get(&digest).is_some_and(|(previous, at)| {
                    previous == &stamp && (stamp.is_some() || Instant::now() < *at)
                }) {
                    continue;
                }
                let mut verified = false;
                let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Ok(bytes) = shared.platform.artifact(&digest)
                        && shared.platform.verify_artifact(&revision, &digest, &bytes)
                    {
                        verified = true;
                        return shared.compilations.enqueue(digest.clone(), bytes).is_ok();
                    }
                    false
                }))
                .unwrap_or(false);
                if prepared {
                    let entry = background_attempts
                        .entry(digest.clone())
                        .or_insert((stamp, 0));
                    entry.1 += 1;
                    seen.insert(digest);
                    // Drain this compilation before reading another artifact.
                    next_scan = Instant::now() + SCAN_INTERVAL;
                    break;
                } else if !verified {
                    rejected.insert(digest, (stamp, Instant::now() + MAX_RETRY_DELAY));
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
