//! The running worker's side of cache removal: which components are in use, and the sweep.
use super::Shared;
use crate::cache::sweep::{Sweeper, Usage};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Instant, SystemTime};

#[derive(Default)]
pub(super) struct Use {
    running: usize,
    last: Option<SystemTime>,
}

/// An execution's claim on a component; its entry is not removed until this drops.
pub(super) struct Held {
    shared: Arc<Shared>,
    digest: String,
}

impl Held {
    pub(super) fn new(shared: &Arc<Shared>, digest: &str) -> Self {
        shared
            .uses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(digest.to_owned())
            .or_default()
            .running += 1;
        Self {
            shared: shared.clone(),
            digest: digest.to_owned(),
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut uses = self
            .shared
            .uses
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(used) = uses.get_mut(&self.digest) {
            used.running -= 1;
            used.last = Some(SystemTime::now());
        }
    }
}

impl Usage for Shared {
    fn gone(&self, digest: &str) -> bool {
        self.platform.component_left(digest)
    }

    fn while_unused(&self, digest: &str, remove: &mut dyn FnMut()) {
        // Both locks are held over the removal: no execution and no compilation starts.
        let uses = self.uses.lock().unwrap_or_else(PoisonError::into_inner);
        if uses.get(digest).is_some_and(|used| used.running > 0) {
            return;
        }
        self.compilations.while_idle(digest, remove);
    }

    fn last_used(&self, digest: &str) -> Option<SystemTime> {
        self.uses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(digest)
            .and_then(|used| used.last)
    }
}

pub(super) fn sweeper(shared: &Shared) -> Sweeper {
    Sweeper::new(
        shared.cache().directory(),
        shared.config.cache_unused_after,
        shared.config.cache_max_bytes,
    )
}

pub(super) fn run(shared: &Shared, sweeper: &mut Sweeper) {
    let swept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        sweeper.sweep(Instant::now(), shared)
    }));
    let Ok(Some(swept)) = swept else { return };
    let cache = shared.cache();
    for key in &swept.removed {
        cache.forget(key);
        shared.memory.forget_key(key);
    }
    for (key, kind) in &swept.failed {
        eprintln!("compiled_code_cache_removal_failed key={key} reason={kind:?}");
    }
    if let Some(limit) = swept.over_limit {
        eprintln!(
            "compiled_code_cache_over_limit bytes={} limit={limit}",
            swept.bytes
        );
    }
    shared
        .uses
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|digest, used| used.running > 0 || swept.cached.contains(digest));
    shared.cache_bytes.store(swept.bytes, Ordering::Release);
    shared
        .cache_removals
        .fetch_add(swept.removed.len() as u64, Ordering::AcqRel);
}
