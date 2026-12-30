//! Bounded process-local verified code. Entries never contain a guest store or host.
use super::platform::SourceIdentity;
use crate::cache::{Loaded, file_identity::FileIdentity};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

pub(super) struct Entry {
    pub loaded: Loaded,
    pub imports: Vec<String>,
    pub source: SourceIdentity,
    pub compiled: FileIdentity,
    bytes: u64,
}

impl Entry {
    pub fn new(
        loaded: Loaded,
        imports: Vec<String>,
        source: SourceIdentity,
        compiled: FileIdentity,
    ) -> Self {
        let image = loaded.component().image_range();
        let bytes = (image.end as usize - image.start as usize) as u64
            + imports.iter().map(|s| s.capacity() as u64).sum::<u64>()
            + 1024 * 1024;
        Self {
            loaded,
            imports,
            source,
            compiled,
            bytes,
        }
    }
}

struct Cached {
    entry: Arc<Entry>,
    used: u64,
}
#[derive(Default)]
struct State {
    entries: HashMap<String, Cached>,
    /// Invalidated code remains charged until its last active attempt releases it.
    retired: Vec<Arc<Entry>>,
    gates: HashMap<String, Weak<Gate>>,
    clock: u64,
    bytes: u64,
}
impl State {
    fn reap(&mut self) {
        self.retired.retain(|entry| Arc::strong_count(entry) > 1);
        self.bytes = self
            .entries
            .values()
            .map(|cached| cached.entry.bytes)
            .sum::<u64>()
            + self.retired.iter().map(|entry| entry.bytes).sum::<u64>();
    }

    fn remove(&mut self, digest: &str) {
        if let Some(old) = self.entries.remove(digest) {
            if Arc::strong_count(&old.entry) > 1 {
                self.retired.push(old.entry);
            } else {
                self.bytes -= old.entry.bytes;
            }
        }
    }
}

pub(super) struct Memory {
    state: Mutex<State>,
    count: usize,
    bytes: u64,
}
#[derive(Default)]
struct Gate {
    busy: Mutex<(bool, u64)>,
    changed: Condvar,
}
pub(super) struct Permit(Option<Arc<Gate>>);
impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(gate) = &self.0 {
            let mut busy = gate.busy.lock().unwrap();
            busy.0 = false;
            busy.1 += 1;
            gate.changed.notify_all();
        }
    }
}
impl Memory {
    pub fn new(count: usize, bytes: u64) -> Self {
        Self {
            state: Mutex::default(),
            count,
            bytes,
        }
    }
    pub fn enabled(&self) -> bool {
        self.count > 0 && self.bytes > 0
    }
    pub fn enter(&self, digest: &str, until: Instant, cancel: &AtomicBool) -> Option<Permit> {
        let gate = {
            let mut state = self.state.lock().unwrap();
            state.gates.retain(|_, gate| gate.strong_count() > 0);
            let gate = state
                .gates
                .get(digest)
                .and_then(Weak::upgrade)
                .unwrap_or_default();
            state.gates.insert(digest.to_owned(), Arc::downgrade(&gate));
            gate
        };
        let mut busy = gate.busy.lock().unwrap();
        let generation = busy.1;
        loop {
            if cancel.load(Ordering::Acquire) || Instant::now() >= until {
                return None;
            }
            // A waiter checks memory once, then loads independently if the first
            // result could not be retained. It must not join another serial load.
            if busy.1 != generation {
                return Some(Permit(None));
            }
            if !busy.0 {
                busy.0 = true;
                break;
            }
            busy = gate
                .changed
                .wait_timeout(busy, Duration::from_millis(5))
                .unwrap()
                .0;
        }
        drop(busy);
        Some(Permit(Some(gate)))
    }
    pub fn get(
        &self,
        digest: &str,
        source: SourceIdentity,
        cache: &crate::cache::Cache,
    ) -> Option<Arc<Entry>> {
        // Opening a volume-backed file must never hold the global memory lock.
        let entry = {
            let state = self.state.lock().unwrap();
            state.entries.get(digest)?.entry.clone()
        };
        let valid = entry.source == source
            && cache.entry_identity(&entry.loaded.key) == Some(entry.compiled);
        let mut state = self.state.lock().unwrap();
        state.reap();
        let current = state.entries.get(digest)?;
        if !Arc::ptr_eq(&current.entry, &entry) {
            return None;
        }
        if !valid {
            state.remove(digest);
            return None;
        }
        state.clock += 1;
        let clock = state.clock;
        let cached = state.entries.get_mut(digest)?;
        cached.used = clock;
        Some(cached.entry.clone())
    }
    pub fn insert(&self, digest: String, entry: Arc<Entry>) {
        if !self.enabled() || entry.bytes > self.bytes {
            return;
        }
        let mut state = self.state.lock().unwrap();
        state.reap();
        state.remove(&digest);
        let active: Vec<_> = state
            .entries
            .values()
            .filter(|cached| Arc::strong_count(&cached.entry) > 1)
            .collect();
        let fixed_count = active.len() + state.retired.len();
        let fixed_bytes = active.iter().map(|cached| cached.entry.bytes).sum::<u64>()
            + state.retired.iter().map(|entry| entry.bytes).sum::<u64>();
        if fixed_count >= self.count || fixed_bytes + entry.bytes > self.bytes {
            return;
        }
        while state.entries.len() + state.retired.len() >= self.count
            || state.bytes + entry.bytes > self.bytes
        {
            let oldest = state
                .entries
                .iter()
                .filter(|(_, cached)| Arc::strong_count(&cached.entry) == 1)
                .min_by_key(|(_, cached)| cached.used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                return;
            };
            if let Some(old) = state.entries.remove(&oldest) {
                state.bytes -= old.entry.bytes;
            }
        }
        state.clock += 1;
        let used = state.clock;
        state.bytes += entry.bytes;
        state.entries.insert(digest, Cached { entry, used });
    }
    #[cfg(any(test, feature = "qualification-hooks"))]
    pub fn stats(&self) -> (usize, u64) {
        let mut state = self.state.lock().unwrap();
        state.reap();
        (state.entries.len() + state.retired.len(), state.bytes)
    }

    pub fn forget_key(&self, key: &str) {
        let mut state = self.state.lock().unwrap();
        let digests: Vec<_> = state
            .entries
            .iter()
            .filter(|(_, cached)| cached.entry.loaded.key == key)
            .map(|(digest, _)| digest.clone())
            .collect();
        for digest in digests {
            state.remove(&digest);
        }
        state.reap();
    }
}
