//! The optional wait after a start: readiness holds until the components that were present are
//! prepared, or the configured time has passed. Once over it never starts again.
use super::{Shared, compilation};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the components still waited for are looked at.
const POLL: Duration = Duration::from_millis(50);

pub(super) struct Warmup {
    started: Instant,
    limit: Duration,
    over: AtomicBool,
    /// The components present at the first scan, the most recent file time first.
    initial: OnceLock<Vec<String>>,
}

impl Warmup {
    /// A zero `limit` waits for nothing.
    pub fn new(limit: Duration) -> Self {
        Self {
            started: Instant::now(),
            limit,
            over: AtomicBool::new(limit.is_zero()),
            initial: OnceLock::new(),
        }
    }

    pub fn over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Where `digest` stands in the first scan's order; later arrivals follow all of them.
    pub fn position(&self, digest: &str) -> usize {
        self.initial
            .get()
            .and_then(|initial| initial.iter().position(|d| d == digest))
            .unwrap_or(usize::MAX)
    }
}

/// The first scan of a worker that waits: which components are there, newest first. It runs on
/// the preparation thread, before anything is compiled.
pub(super) fn first_scan(shared: &Shared) {
    if shared.warmup.over() {
        return;
    }
    let present = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut present: Vec<_> = shared
            .platform
            .present_components()
            .into_iter()
            .map(|digest| (shared.platform.component_time(&digest), digest))
            .collect();
        present.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        present.into_iter().map(|(_, digest)| digest).collect()
    }))
    .unwrap_or_default();
    let _ = shared.warmup.initial.set(present);
}

/// Ends the wait and reports it once. It has its own thread, so that a running compilation
/// delays neither the time limit nor the notice of a removed component.
pub(super) fn watch(shared: &Shared) {
    let warmup = &shared.warmup;
    let mut pending: Option<Vec<&str>> = None;
    let (mut prepared, mut failed) = (0usize, 0usize);
    let timed_out = loop {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        if pending.is_none() {
            pending = warmup
                .initial
                .get()
                .map(|initial| initial.iter().map(String::as_str).collect());
        }
        if let Some(pending) = &mut pending {
            let cache = shared.cache();
            pending.retain(|digest| {
                let state = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    compilation::state_of(shared, &cache, digest).0
                }))
                .unwrap_or("preparing");
                match state {
                    "ready" => prepared += 1,
                    "failed" => failed += 1,
                    // Removed from the directory: nothing left to wait for.
                    "unknown" => {}
                    _ => return true,
                }
                false
            });
            if pending.is_empty() {
                break false;
            }
        }
        let left = warmup.limit.saturating_sub(warmup.started.elapsed());
        if left.is_zero() {
            break true;
        }
        std::thread::sleep(left.min(POLL));
    };
    warmup.over.store(true, Ordering::Release);
    shared.platform.preparation_waited(&format!(
        "component_preparation_wait_ended prepared={prepared} failed={failed} duration_ms={} \
         timed_out={timed_out}",
        warmup.started.elapsed().as_millis()
    ));
}
