//! Lazy canonical-ABI arguments: list lengths are checked before element reads,
//! and strings are checked after `to_str`, before copying. UTF-8 borrows guest
//! memory. UTF-16 and Latin-1 decoding allocates inside Wasmtime; that allocation
//! is bounded by the guest linear memory capped by the store limiter. UTF-8
//! validation still takes CPU proportional to the guest range. No raw ABI lifting.
use super::secrets::SecretValues;
use super::{
    Bindings, ClockKind, Context, HostError, Level, Operation, Pair, Reply, import_allowed,
};
use crate::host::secrets::Scrubbed;
use std::collections::BTreeMap;
use std::sync::{
    Arc, Condvar, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wasmtime::component::{
    Component, ComponentType, Instance, Lift, Linker, LinkerInstance, Resource, ResourceType,
    WasmList, WasmStr,
};
use wasmtime::{Engine, ResourceLimiter, Store, StoreContextMut, StoreLimits, StoreLimitsBuilder};

pub use crate::limits::{BUFFER_BYTES, GUEST_MEMORY_BYTES};
use crate::limits::{Field, Limits};
// Separate per-invocation bounds for the narrow WASI random and stdout APIs.
const WASI_BYTES: usize = 65_536;
// Tables allocate host memory separately from guest linear memory. Bound each
// of the four permitted tables, including growth after instantiation.
const GUEST_TABLE_ELEMENTS: usize = 65_536;
// Retained storage metadata is outside guest linear memory. With at most 1024
// live handles, this bounds retained keys to 1 MiB, independently of call count.
const STORAGE_KEY_BYTES: usize = 1024;
// Execution handles retain their workflow target and execution id outside guest
// linear memory too. Bound each like a storage key, so 1024 live handles retain
// at most 2 MiB of execution metadata, independently of call count.
const EXECUTION_ID_BYTES: usize = 1024;
// ADR 0007's qualification concurrency is 20. Reserve four additional helpers
// for detached calls, but bound *all* running helpers, including binding drops.
const HELPER_THREADS: usize = 20 + 4;
const STALLED_PER_BINDING: usize = 4;

#[derive(Default)]
struct BudgetState {
    live: usize,
    stalled: BTreeMap<usize, usize>,
}
#[derive(Default)]
struct ThreadBudget {
    state: Mutex<BudgetState>,
    available: Condvar,
}
#[derive(Default)]
struct CallState {
    detached: bool,
    finished: bool,
}
struct CallTicket {
    budget: &'static ThreadBudget,
    binding_id: usize,
    // Keep the allocation identity stable even during the binding's destructor.
    _binding: Weak<dyn Bindings>,
    state: Mutex<CallState>,
}
struct Permit(Arc<CallTicket>);

impl CallTicket {
    fn detach(&self) {
        // Always lock budget before call state, as in Permit::drop.
        let mut budget = self
            .budget
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut call = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !call.finished && !call.detached {
            call.detached = true;
            *budget.stalled.entry(self.binding_id).or_default() += 1;
            self.budget.available.notify_all();
        }
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let ticket = &self.0;
        let mut budget = ticket
            .budget
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut call = ticket
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        call.finished = true;
        budget.live -= 1;
        if call.detached {
            let remaining = budget
                .stalled
                .get_mut(&ticket.binding_id)
                .expect("detached call is registered");
            *remaining -= 1;
            if *remaining == 0 {
                budget.stalled.remove(&ticket.binding_id);
            }
        }
        ticket.budget.available.notify_all();
    }
}
fn permit(
    binding: &Arc<dyn Bindings>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<Permit, HostError> {
    // One budget for this worker process, independent of guest/store lifetime.
    static BUDGET: OnceLock<ThreadBudget> = OnceLock::new();
    let budget = BUDGET.get_or_init(ThreadBudget::default);
    let binding_id = Arc::as_ptr(binding) as *const () as usize;
    let mut state = budget
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(HostError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HostError::Timeout);
        }
        if state.stalled.get(&binding_id).copied().unwrap_or(0) >= STALLED_PER_BINDING
            || state.stalled.values().sum::<usize>() >= HELPER_THREADS
        {
            return Err(HostError::LimitExceeded);
        }
        if state.live < HELPER_THREADS {
            state.live += 1;
            return Ok(Permit(Arc::new(CallTicket {
                budget,
                binding_id,
                _binding: Arc::downgrade(binding),
                state: Mutex::new(CallState::default()),
            })));
        }
        // Healthy contention waits within the call deadline instead of returning
        // a spurious limit error. Cancellation is independent of fuel/epochs.
        state = budget
            .available
            .wait_timeout(state, remaining.min(Duration::from_millis(2)))
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

// The helper thread owns every binding capture; its permit is held by a joiner
// thread instead. Thread-local destructors run after Helper::run returns, so
// only a completed join, which observes thread termination, may release the
// permit: a binding destructor or TLS destructor that stalls keeps its slot.
struct Helper {
    binding: Arc<dyn Bindings>,
    context: Context,
    cancelled: Arc<AtomicBool>,
    operation: Option<Operation>,
    http_sent: Arc<std::sync::atomic::AtomicU8>,
    send: mpsc::SyncSender<Result<Reply, HostError>>,
    deadline: Instant,
    contract: Limits,
}
impl Helper {
    fn run(mut self) {
        let result = match self.operation.take().expect("helper operation") {
            Operation::Http(request) => super::net::request_tracked(
                self.binding.as_ref(),
                &self.context,
                request,
                self.deadline,
                self.cancelled.clone(),
                self.contract,
                self.http_sent.clone(),
            )
            .map(Reply::Http),
            operation => self.binding.call(&self.context, operation),
        };
        let _ = self.send.send(result);
    }
}

struct Bytes {
    used: usize,
    limit: usize,
}
impl Bytes {
    fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }
    fn add(&mut self, bytes: usize) -> Result<(), HostError> {
        if self
            .used
            .checked_add(bytes)
            .is_none_or(|sum| sum > self.limit)
        {
            return Err(HostError::LimitExceeded);
        }
        self.used += bytes;
        Ok(())
    }
}

fn empty(reply: Reply) -> Result<(), HostError> {
    match reply {
        Reply::Empty => Ok(()),
        _ => Err(HostError::Denied),
    }
}

struct Object;
struct Checkpoint;
struct Execution;

fn string(
    value: &WasmStr,
    store: &StoreContextMut<'_, Host>,
    bytes: &mut Bytes,
) -> Result<String, HostError> {
    bytes.add(4)?;
    string_content(value, store, bytes)
}

fn string_content(
    value: &WasmStr,
    store: &StoreContextMut<'_, Host>,
    bytes: &mut Bytes,
) -> Result<String, HostError> {
    let value = value.to_str(store).map_err(|_| HostError::Denied)?;
    bytes.add(value.len())?;
    Ok(value.into_owned())
}

fn data(
    value: &WasmList<u8>,
    store: &mut StoreContextMut<'_, Host>,
    bytes: &mut Bytes,
) -> Result<Vec<u8>, HostError> {
    bytes.add(4)?;
    bytes.add(value.len())?;
    Ok(value.as_le_slice(store).to_vec())
}

#[derive(ComponentType, Lift)]
#[component(record)]
struct LazyPair {
    name: WasmStr,
    value: WasmStr,
}

fn pairs(
    value: &WasmList<LazyPair>,
    store: &mut StoreContextMut<'_, Host>,
    bytes: &mut Bytes,
) -> Result<Vec<Pair>, HostError> {
    bytes.add(4)?;
    bytes.add(value.len().checked_mul(8).ok_or(HostError::LimitExceeded)?)?;
    let mut result = Vec::new();
    for index in 0..value.len() {
        let pair = value
            .get(&mut *store, index)
            .ok_or(HostError::Denied)?
            .map_err(|_| HostError::Denied)?;
        let name = string_content(&pair.name, store, bytes)?;
        let value = string_content(&pair.value, store, bytes)?;
        result.push(Pair { name, value });
    }
    Ok(result)
}

// Validate the whole aggregate before making any UTF-8 host copy. In particular,
// a large valid prefix of fields cannot allocate before a later oversized field.
fn preflight(
    store: &mut StoreContextMut<'_, Host>,
    strings: &[&WasmStr],
    lists: &[&WasmList<u8>],
    fields: Option<&WasmList<LazyPair>>,
    overhead: usize,
) -> Result<(), HostError> {
    let mut bytes = Bytes::new(store.data().input_limit());
    bytes.add(overhead)?;
    for list in lists {
        bytes.add(4)?;
        bytes.add(list.len())?;
    }
    if let Some(fields) = fields {
        bytes.add(4)?;
        bytes.add(
            fields
                .len()
                .checked_mul(8)
                .ok_or(HostError::LimitExceeded)?,
        )?;
    }
    for string in strings {
        let value = string.to_str(&*store).map_err(|_| HostError::Denied)?;
        bytes.add(4)?;
        bytes.add(value.len())?;
    }
    if let Some(fields) = fields {
        for index in 0..fields.len() {
            let pair = fields
                .get(&mut *store, index)
                .ok_or(HostError::Denied)?
                .map_err(|_| HostError::Denied)?;
            for string in [&pair.name, &pair.value] {
                let value = string.to_str(&*store).map_err(|_| HostError::Denied)?;
                bytes.add(value.len())?;
            }
        }
    }
    Ok(())
}

pub struct Host {
    pub context: Context,
    /// The values `falcone:host/secrets` answers from; empty denies every name.
    secrets: SecretValues,
    pub bindings: Arc<dyn Bindings>,
    limits: StoreLimits,
    contract: Limits,
    buffer_limited: AtomicBool,
    memory_limited: bool,
    ticker: Option<EpochTicker>,
    call_timeout: Duration,
    cancelled: Arc<AtomicBool>,
    uncertain: AtomicBool,
    call_cancelled: AtomicBool,
    keys: BTreeMap<u32, (bool, String)>,
    next_handle: u32,
    executions: BTreeMap<u32, (String, String)>,
    /// The absolute execution deadline, computed once at admission. When set, nothing
    /// re-derives a deadline from a duration.
    until: Option<Instant>,
    fuel: u64,
    max_host_calls: u64,
    host_calls: AtomicU64,
    http_calls: AtomicU64,
    // A pre-send HTTP transport failure uses the existing cancelled WIT error,
    // but a guest that handles it has neither cancelled nor mutated the attempt.
    handled_http_failure: AtomicBool,
    host_call_budget_exceeded: AtomicBool,
    late_host_call: AtomicBool,
    fuel_exhausted: AtomicBool,
    stdout_bytes: usize,
    stdout_truncated: bool,
    /// The accepted stdout bytes, held until the invocation ends.
    stdout: Mutex<Vec<u8>>,
}

impl Host {
    /// Invocation-local stdout metadata: accepted bytes and whether any were dropped.
    pub fn stdout_summary(&self) -> (usize, bool) {
        (self.stdout_bytes, self.stdout_truncated)
    }

    /// Hands the invocation's whole buffered stdout to its log record as one
    /// [`Operation::Stdout`], through the supervised host-call path: the call deadline, the
    /// execution deadline and cancellation all apply. The bytes are decoded once, so no
    /// character is split between writes, and the record redacts the text before it cuts
    /// it into lines. Returns false when the record did not keep all of it; nothing is
    /// retried.
    pub fn flush_stdout(&self) -> bool {
        let bytes = Scrubbed(std::mem::take(
            &mut *self
                .stdout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ));
        if bytes.is_empty() {
            return true;
        }
        // The record overwrites the text it is given.
        let text = String::from_utf8_lossy(&bytes).into_owned();
        self.call(Operation::Stdout { text })
            .and_then(empty)
            .is_ok()
    }

    pub fn new(context: Context, bindings: Arc<dyn Bindings>) -> Self {
        Self::with_limits(context, bindings, Limits::compatibility())
    }

    pub fn with_limits(context: Context, bindings: Arc<dyn Bindings>, contract: Limits) -> Self {
        Self {
            context,
            secrets: SecretValues::default(),
            bindings,
            limits: StoreLimitsBuilder::new()
                .memory_size(contract.value(Field::GuestMemoryBytes) as usize)
                .memories(1)
                .tables(4)
                .table_elements(GUEST_TABLE_ELEMENTS)
                .build(),
            contract,
            buffer_limited: AtomicBool::new(false),
            memory_limited: false,
            ticker: None,
            call_timeout: contract.duration(Field::HostCallDeadlineMs),
            cancelled: Arc::new(AtomicBool::new(false)),
            uncertain: AtomicBool::new(false),
            call_cancelled: AtomicBool::new(false),
            keys: BTreeMap::new(),
            next_handle: 0,
            executions: BTreeMap::new(),
            until: None,
            fuel: u64::MAX,
            max_host_calls: u64::MAX,
            host_calls: AtomicU64::new(0),
            http_calls: AtomicU64::new(0),
            handled_http_failure: AtomicBool::new(false),
            host_call_budget_exceeded: AtomicBool::new(false),
            late_host_call: AtomicBool::new(false),
            fuel_exhausted: AtomicBool::new(false),
            stdout_bytes: 0,
            stdout_truncated: false,
            stdout: Mutex::new(Vec::new()),
        }
    }

    /// The secret values of this attempt, fetched before the guest starts.
    pub fn set_secrets(&mut self, secrets: SecretValues) {
        self.secrets = secrets;
    }

    /// Pins the absolute deadline of this execution. Instantiation, the store's epoch
    /// deadline and every host call derive from this one instant.
    pub fn set_until(&mut self, until: Instant) {
        self.until = Some(until);
    }

    pub fn until(&self) -> Option<Instant> {
        self.until
    }

    /// The store's fuel for this execution; running out of fuel ends it.
    pub fn set_fuel(&mut self, fuel: u64) {
        self.fuel = fuel;
    }

    /// The most guest-to-host entries one execution may make.
    pub fn set_max_host_calls(&mut self, max: u64) {
        self.max_host_calls = max;
    }

    pub fn fuel_exhausted(&self) -> bool {
        self.fuel_exhausted.load(Ordering::Acquire)
    }

    pub fn host_call_budget_exceeded(&self) -> bool {
        self.host_call_budget_exceeded.load(Ordering::Acquire)
    }

    pub fn late_host_call(&self) -> bool {
        self.late_host_call.load(Ordering::Acquire)
    }

    pub(super) fn fuel(&self) -> u64 {
        self.fuel
    }

    pub(super) fn note_trap(&self, error: &wasmtime::Error) {
        if matches!(
            error.downcast_ref::<wasmtime::Trap>(),
            Some(wasmtime::Trap::OutOfFuel)
        ) {
            self.fuel_exhausted.store(true, Ordering::Release);
        }
    }

    /// Every guest-to-host entry passes here first, including resource callbacks and calls
    /// that authorization later refuses. The deadline is checked before the entry is counted,
    /// so a late call ends the execution as a timeout even when it would also exceed the
    /// budget. A refusal traps the guest before the call reaches the host.
    pub(super) fn enter(&self) -> wasmtime::Result<()> {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            self.late_host_call.store(true, Ordering::Release);
            return Err(wasmtime::Error::msg("host-call-after-deadline"));
        }
        let entered = self
            .host_calls
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        if entered > self.max_host_calls {
            self.host_call_budget_exceeded
                .store(true, Ordering::Release);
            return Err(wasmtime::Error::msg("host-call-budget-exceeded"));
        }
        Ok(())
    }

    pub fn set_call_timeout(&mut self, timeout: Duration) {
        self.call_timeout = timeout.min(self.contract.duration(Field::HostCallDeadlineMs));
    }

    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// Adopts a cancel flag owned by the caller, so that one flag stops the whole execution.
    pub fn set_cancellation(&mut self, flag: Arc<AtomicBool>) {
        self.cancelled = flag;
    }

    pub fn uncertain_host_call(&self) -> bool {
        self.uncertain.load(Ordering::Acquire)
    }

    pub fn cancelled_host_call(&self) -> bool {
        self.call_cancelled.load(Ordering::Acquire)
    }

    fn unacknowledged(&self, mutating: bool) {
        if mutating {
            self.uncertain.store(true, Ordering::Release);
        }
        self.call_cancelled.store(true, Ordering::Release);
    }

    pub(super) fn input_limit(&self) -> usize {
        self.contract.value(Field::GuestToHostBytes) as usize
    }
    pub(super) fn output_limit(&self) -> usize {
        self.contract.value(Field::HostToGuestBytes) as usize
    }
    pub(super) fn guest_duration(&self) -> Duration {
        self.contract.duration(Field::GuestDeadlineMs)
    }
    pub fn memory_limited(&self) -> bool {
        self.memory_limited
    }
    pub fn buffer_limited(&self) -> bool {
        self.buffer_limited.load(Ordering::Acquire)
    }
    pub(super) fn record<T>(&self, result: &Result<T, HostError>) {
        if self.handled_http_failure.swap(false, Ordering::AcqRel) {
            return;
        }
        match result {
            Err(HostError::LimitExceeded) => self.buffer_limited.store(true, Ordering::Release),
            Err(HostError::Timeout | HostError::Cancelled) => {
                self.call_cancelled.store(true, Ordering::Release)
            }
            _ => {}
        }
    }

    fn handle(&mut self) -> Result<u32, HostError> {
        if self.keys.len() + self.executions.len() >= 1024 {
            return Err(HostError::LimitExceeded);
        }
        let handle = self.next_handle;
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .ok_or(HostError::LimitExceeded)?;
        Ok(handle)
    }

    fn key(&self, rep: u32, checkpoint: bool) -> Result<String, HostError> {
        self.keys
            .get(&rep)
            .filter(|(kind, key)| *kind == checkpoint && self.context.grants.allows_key(key))
            .map(|(_, key)| key.clone())
            .ok_or(HostError::Denied)
    }

    fn call(&self, operation: Operation) -> Result<Reply, HostError> {
        self.handled_http_failure.store(false, Ordering::Release);
        // Dispatch is the handoff to the helper, not entry into the binding.
        // Conservatively include HTTP and progress, which can have external effects.
        // Stdout lines only reach the invocation's log record, like guest logging.
        let mutating = !matches!(
            operation,
            Operation::Read { .. } | Operation::Log { .. } | Operation::Stdout { .. }
        );
        if self.cancelled.load(Ordering::Acquire) {
            self.call_cancelled.store(true, Ordering::Release);
            return Err(HostError::Cancelled);
        }
        // Each call is bounded by the host-call ceiling and by what is left until `until`.
        let timeout = if matches!(operation, Operation::Http(_)) {
            if self.http_calls.fetch_add(1, Ordering::AcqRel) >= 20 {
                self.handled_http_failure.store(true, Ordering::Release);
                return Err(HostError::LimitExceeded);
            }
            self.call_timeout.min(Duration::from_secs(10))
        } else {
            self.call_timeout
        };
        let mut deadline = Instant::now() + timeout;
        if let Some(until) = self.until {
            deadline = deadline.min(until);
        }
        let permit = permit(&self.bindings, deadline, &self.cancelled)?;
        let ticket = permit.0.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let is_http = matches!(operation, Operation::Http(_));
        let http_sent = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let helper = Helper {
            http_sent: http_sent.clone(),
            binding: self.bindings.clone(),
            context: self.context.clone(),
            cancelled: self.cancelled.clone(),
            operation: Some(operation),
            send,
            deadline,
            contract: self.contract,
        };
        // Each permit covers one helper and its joiner. If the helper cannot be
        // spawned, its closure, and with it the reply sender, is dropped, so the
        // caller observes a disconnected channel and fails closed.
        std::thread::Builder::new()
            .name("capability-joiner".into())
            .spawn(move || {
                let _permit = permit;
                if let Ok(helper) = std::thread::Builder::new()
                    .name("capability-binding".into())
                    .spawn(move || helper.run())
                {
                    let _ = helper.join();
                }
            })
            .map_err(|_| HostError::LimitExceeded)?;
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                ticket.detach();
                self.unacknowledged(
                    mutating && (!is_http || (http_sent.load(Ordering::Acquire) == 1)),
                );
                return Err(HostError::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                ticket.detach();
                // Seal the send state before deciding that a timeout was pre-send.
                // A detached helper can no longer begin an external effect.
                let sent = http_sent.swap(2, Ordering::AcqRel) == 1;
                if is_http
                    && !sent
                    && !self.cancelled.load(Ordering::Acquire)
                    && self.until.is_none_or(|until| Instant::now() < until)
                {
                    self.handled_http_failure.store(true, Ordering::Release);
                } else {
                    self.unacknowledged(mutating && (!is_http || sent));
                }
                return Err(HostError::Timeout);
            }
            match receive.recv_timeout(remaining.min(Duration::from_millis(2))) {
                Ok(reply) => {
                    // A timeout/cancellation reply does not acknowledge that an
                    // external effect was rolled back. The HTTP gate can also
                    // produce this error after a successful exchange or redirect.
                    if matches!(reply, Err(HostError::Timeout | HostError::Cancelled)) {
                        if is_http && http_sent.load(Ordering::Acquire) != 1 {
                            self.handled_http_failure.store(true, Ordering::Release);
                        } else {
                            self.unacknowledged(
                                mutating && (!is_http || (http_sent.load(Ordering::Acquire) == 1)),
                            );
                        }
                    }
                    return reply;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.unacknowledged(
                        mutating && (!is_http || (http_sent.load(Ordering::Acquire) == 1)),
                    );
                    return Err(HostError::Denied);
                }
            }
        }
    }
}

fn storage_resource<T: Send + 'static>(
    linker: &mut LinkerInstance<'_, Host>,
    names: [&str; 4],
    checkpoint: bool,
) -> wasmtime::Result<()> {
    linker.resource(names[0], ResourceType::host::<T>(), |mut store, rep| {
        store.data().enter()?;
        store.data_mut().keys.remove(&rep);
        Ok(())
    })?;
    linker.func_wrap(
        names[1],
        move |mut store: StoreContextMut<'_, Host>, (key,): (WasmStr,)| {
            store.data().enter()?;
            let result: Result<Resource<T>, HostError> = (|| {
                let key = key.to_str(&store).map_err(|_| HostError::Denied)?;
                let mut bytes = Bytes::new(store.data().input_limit());
                bytes.add(4)?;
                bytes.add(key.len())?;
                if key.len() > STORAGE_KEY_BYTES {
                    return Err(HostError::LimitExceeded);
                }
                if !store.data().context.grants.allows_key(&key) {
                    return Err(HostError::Denied);
                }
                let key = key.into_owned();
                let rep = store.data_mut().handle()?;
                store.data_mut().keys.insert(rep, (checkpoint, key));
                Ok(Resource::new_own(rep))
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    linker.func_wrap(
        names[2],
        move |store: StoreContextMut<'_, Host>, (handle,): (Resource<T>,)| {
            store.data().enter()?;
            let result: Result<Vec<u8>, HostError> = (|| {
                let key = store.data().key(handle.rep(), checkpoint)?;
                let Reply::Data(data) = store.data().call(Operation::Read { key, checkpoint })?
                else {
                    return Err(HostError::Denied);
                };
                let mut bytes = Bytes::new(store.data().output_limit());
                bytes.add(4)?;
                bytes.add(data.len())?;
                Ok(data)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    linker.func_wrap(
        names[3],
        move |mut store: StoreContextMut<'_, Host>,
              (handle, data_arg): (Resource<T>, WasmList<u8>)| {
            store.data().enter()?;
            let result: Result<(), HostError> = (|| {
                preflight(&mut store, &[], &[&data_arg], None, 4)?;
                let key = store.data().key(handle.rep(), checkpoint)?;
                let mut bytes = Bytes::new(store.data().input_limit());
                bytes.add(4)?;
                let data = data(&data_arg, &mut store, &mut bytes)?;
                empty(store.data().call(Operation::Write {
                    key,
                    checkpoint,
                    data,
                })?)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )
}

struct Stdout;
pub struct WasiError;
#[derive(ComponentType, wasmtime::component::Lower)]
#[component(variant)]
pub enum StreamError {
    #[component(name = "last-operation-failed")]
    LastOperationFailed(Resource<WasiError>),
    #[component(name = "closed")]
    Closed,
}

fn link_stdout(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    linker.instance("wasi:io/error@0.2.0")?.resource(
        "error",
        ResourceType::host::<WasiError>(),
        |store, _| {
            store.data().enter()?;
            Err(wasmtime::Error::msg("unissued io error"))
        },
    )?;
    let mut streams = linker.instance("wasi:io/streams@0.2.0")?;
    streams.resource(
        "output-stream",
        ResourceType::host::<Stdout>(),
        |store, _| store.data().enter(),
    )?;
    for name in [
        "[method]output-stream.write",
        "[method]output-stream.blocking-write-and-flush",
    ] {
        streams.func_wrap(
            name,
            |mut store: StoreContextMut<'_, Host>,
             (handle, bytes): (Resource<Stdout>, WasmList<u8>)| {
                store.data().enter()?;
                if handle.rep() != 0 {
                    return Ok((Err::<(), _>(StreamError::Closed),));
                }
                // The configured guest-to-host limit bounds each write and the WASI cap
                // the invocation. Only accepted bytes are copied; the rest are dropped.
                let slice = bytes.as_le_slice(&store);
                let length = slice.len();
                let host = store.data();
                let accepted = length
                    .min(host.input_limit())
                    .min(WASI_BYTES - host.stdout_bytes);
                let kept = Scrubbed(slice[..accepted].to_vec());
                let host = store.data_mut();
                // Grows without leaving a copy of earlier output behind.
                let stdout = host
                    .stdout
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut buffer = Scrubbed(std::mem::take(stdout));
                buffer.append(&kept);
                *stdout = std::mem::take(&mut buffer.0);
                host.stdout_bytes += accepted;
                host.stdout_truncated |= accepted < length;
                Ok((Ok::<(), StreamError>(()),))
            },
        )?;
    }
    streams.func_wrap(
        "[method]output-stream.check-write",
        |store: StoreContextMut<'_, Host>, (handle,): (Resource<Stdout>,)| {
            store.data().enter()?;
            let host = store.data();
            let result = if handle.rep() == 0 {
                Ok((WASI_BYTES - host.stdout_bytes).min(host.input_limit()) as u64)
            } else {
                Err(StreamError::Closed)
            };
            Ok((result,))
        },
    )?;
    for name in [
        "[method]output-stream.flush",
        "[method]output-stream.blocking-flush",
    ] {
        streams.func_wrap(
            name,
            |store: StoreContextMut<'_, Host>, (handle,): (Resource<Stdout>,)| {
                store.data().enter()?;
                Ok((if handle.rep() == 0 {
                    Ok(())
                } else {
                    Err(StreamError::Closed)
                },))
            },
        )?;
    }
    linker.instance("wasi:cli/stdout@0.2.0")?.func_wrap(
        "get-stdout",
        |store: StoreContextMut<'_, Host>, (): ()| {
            store.data().enter()?;
            Ok((Resource::<Stdout>::new_own(0),))
        },
    )?;
    Ok(())
}

/// Whole milliseconds only, the resolution `clock.wit` states. The steady origin is one per
/// worker process, so no reading can be below an earlier one, in this invocation or another.
/// It starts at 1: Go's `time` package takes a reading of 0 to mean "no monotonic clock".
fn clock_millis(kind: ClockKind) -> wasmtime::Result<u64> {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let elapsed = match kind {
        ClockKind::Utc => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| wasmtime::Error::msg("system clock before 1970"))?,
        ClockKind::Steady => ORIGIN.get_or_init(Instant::now).elapsed() + Duration::from_millis(1),
    };
    u64::try_from(elapsed.as_millis()).map_err(|_| wasmtime::Error::msg("clock out of range"))
}

fn link_clock(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    linker.instance("falcone:host/clock@0.2.0")?.func_wrap(
        "now",
        |store: StoreContextMut<'_, Host>, (kind,): (ClockKind,)| {
            let host = store.data();
            host.enter()?;
            // The eight result bytes count against a narrowed host-to-guest limit too.
            if host.output_limit() < 8 {
                host.record::<()>(&Err(HostError::LimitExceeded));
                return Err(wasmtime::Error::msg("clock byte limit exceeded"));
            }
            Ok((clock_millis(kind)?,))
        },
    )?;
    Ok(())
}

// ring is already an exactly pinned production dependency. SystemRandom uses the
// operating system CSPRNG; errors trap rather than substituting predictable bytes.
fn link_random(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut random = linker.instance("wasi:random/random@0.2.0")?;
    random.func_wrap(
        "get-random-u64",
        |store: StoreContextMut<'_, Host>, (): ()| {
            let host = store.data();
            host.enter()?;
            // The eight result bytes count against a narrowed host-to-guest limit too.
            if host.output_limit() < 8 {
                host.record::<()>(&Err(HostError::LimitExceeded));
                return Err(wasmtime::Error::msg("random byte limit exceeded"));
            }
            let mut bytes = [0; 8];
            SystemRandom::new()
                .fill(&mut bytes)
                .map_err(|_| wasmtime::Error::msg("OS randomness unavailable"))?;
            Ok((u64::from_le_bytes(bytes),))
        },
    )?;
    random.func_wrap(
        "get-random-bytes",
        |store: StoreContextMut<'_, Host>, (len,): (u64,)| {
            let host = store.data();
            host.enter()?;
            // Checked before allocation: the configured limit can be below the WASI cap.
            if len > WASI_BYTES.min(host.output_limit()) as u64 {
                host.record::<()>(&Err(HostError::LimitExceeded));
                return Err(wasmtime::Error::msg("random byte limit exceeded"));
            }
            let mut bytes = vec![0; len as usize];
            SystemRandom::new()
                .fill(&mut bytes)
                .map_err(|_| wasmtime::Error::msg("OS randomness unavailable"))?;
            Ok((bytes,))
        },
    )?;
    Ok(())
}

/// Qualification-only: compiles raw source in process, never native artifacts.
/// A runtime adapter must use the supervised trusted compiler for tenant input;
/// this fixture entry point does not enforce compilation CPU or memory budgets.
pub fn instantiate(
    engine: &Engine,
    source: impl AsRef<[u8]>,
    host: Host,
) -> wasmtime::Result<(Store<Host>, Instance)> {
    let component = Component::new(engine, source)?;
    let deadline = Instant::now() + host.contract.duration(Field::GuestDeadlineMs);
    let fuel = host.fuel();
    let mut store = Store::new(engine, host);
    // The local harness also accepts the production fuel-enabled engine.
    // Initialize its budget before component initialization can execute code.
    if store.get_fuel().is_ok() {
        store.set_fuel(fuel)?;
    }
    let instance = instantiate_in_store(engine, &component, &mut store, deadline)?;
    Ok((store, instance))
}

// Keep ownership in the caller so start traps and every later failure retain Host.
pub(super) fn instantiate_in_store(
    engine: &Engine,
    component: &Component,
    store: &mut Store<Host>,
    deadline: Instant,
) -> wasmtime::Result<Instance> {
    let host = store.data();
    let mut context_bytes = Bytes::new(host.output_limit());
    for value in [
        &host.context.invocation_key,
        &host.context.attempt_id,
        &host.context.idempotency_key,
    ] {
        context_bytes
            .add(4)
            .and_then(|()| context_bytes.add(value.len()))
            .map_err(|_| wasmtime::Error::msg("limit-exceeded: invocation context"))?;
    }
    for (name, _) in component.component_type().imports(engine) {
        if !import_allowed(name, &host.context.grants) {
            return Err(wasmtime::Error::msg(format!("denied import: {name}")));
        }
    }
    let mut linker = Linker::new(engine);
    link_clock(&mut linker)?;
    link_random(&mut linker)?;
    link_stdout(&mut linker)?;
    linker
        .instance("falcone:host/cancellation@0.2.0")?
        .func_wrap(
            "is-cancelled",
            |store: StoreContextMut<'_, Host>, (): ()| {
                store.data().enter()?;
                Ok((store.data().cancelled.load(Ordering::Acquire),))
            },
        )?;
    let mut context = linker.instance("falcone:host/invocation-context@0.2.0")?;
    context.func_wrap(
        "invocation-key",
        |store: StoreContextMut<'_, Host>, (): ()| {
            store.data().enter()?;
            Ok((store.data().context.invocation_key.clone(),))
        },
    )?;
    context.func_wrap("attempt-id", |store: StoreContextMut<'_, Host>, (): ()| {
        store.data().enter()?;
        Ok((store.data().context.attempt_id.clone(),))
    })?;
    context.func_wrap(
        "idempotency-key",
        |store: StoreContextMut<'_, Host>, (): ()| {
            store.data().enter()?;
            Ok((store.data().context.idempotency_key.clone(),))
        },
    )?;
    let mut progress = linker.instance("falcone:host/progress@0.2.0")?;
    progress.resource(
        "checkpoint",
        ResourceType::host::<Checkpoint>(),
        |mut store, rep| {
            store.data().enter()?;
            store.data_mut().keys.remove(&rep);
            Ok(())
        },
    )?;
    progress.func_wrap(
        "report",
        |store: StoreContextMut<'_, Host>, (completed, total, message): (u64, u64, WasmStr)| {
            store.data().enter()?;
            let result: Result<(), HostError> = (|| {
                let mut bytes = Bytes::new(store.data().input_limit());
                bytes.add(16)?;
                let message = string(&message, &store, &mut bytes)?;
                empty(store.data().call(Operation::Progress {
                    completed,
                    total,
                    message,
                })?)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    progress.func_wrap(
        "report-checkpoint",
        |store: StoreContextMut<'_, Host>, (handle,): (Resource<Checkpoint>,)| {
            store.data().enter()?;
            let result: Result<(), HostError> = (|| {
                let key = store.data().key(handle.rep(), true)?;
                empty(store.data().call(Operation::ProgressCheckpoint { key })?)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    // Always linked: a name the attempt was not given is denied.
    linker.instance("falcone:host/secrets@0.2.0")?.func_wrap(
        "get",
        |mut store: StoreContextMut<'_, Host>, (name,): (WasmStr,)| {
            store.data().enter()?;
            let result: Result<Arc<String>, HostError> = (|| {
                preflight(&mut store, &[&name], &[], None, 0)?;
                let name = name.to_str(&store).map_err(|_| HostError::Denied)?;
                let value = store.data().secrets.get(&name).ok_or(HostError::Denied)?;
                // Checked before lowering copies the value into guest memory.
                let mut bytes = Bytes::new(store.data().output_limit());
                bytes.add(4)?;
                bytes.add(value.len())?;
                Ok(value)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    if !host.context.grants.topics.is_empty() {
        linker.instance("falcone:host/events@0.2.0")?.func_wrap(
            "publish",
            |mut store: StoreContextMut<'_, Host>,
             (destination, payload): (WasmStr, WasmList<u8>)| {
                store.data().enter()?;
                let result = (|| {
                    preflight(&mut store, &[&destination], &[&payload], None, 0)?;
                    let mut bytes = Bytes::new(store.data().input_limit());
                    let destination = string(&destination, &store, &mut bytes)?;
                    // Check list length before reading or copying even one element.
                    let payload = data(&payload, &mut store, &mut bytes)?;
                    if !store
                        .data()
                        .context
                        .grants
                        .topics
                        .iter()
                        .any(|topic| topic == &destination && !topic.contains('*'))
                    {
                        return Err(HostError::Denied);
                    }
                    empty(store.data().call(Operation::Publish {
                        destination,
                        payload,
                    })?)
                })();
                store.data().record(&result);
                Ok((result,))
            },
        )?;
    }
    linker.instance("falcone:host/logging@0.2.0")?.func_wrap(
        "log",
        |mut store: StoreContextMut<'_, Host>,
         (severity, message, fields): (Level, WasmStr, WasmList<LazyPair>)| {
            store.data().enter()?;
            let result: Result<(), HostError> = (|| {
                preflight(&mut store, &[&message], &[], Some(&fields), 1)?;
                let mut bytes = Bytes::new(store.data().input_limit());
                bytes.add(1)?;
                let message = string(&message, &store, &mut bytes)?;
                let mut fields = pairs(&fields, &mut store, &mut bytes)?;
                for field in &mut fields {
                    let name = field.name.to_ascii_lowercase();
                    if ["secret", "password", "token", "credential", "authorization"]
                        .iter()
                        .any(|word| name.contains(word))
                    {
                        field.value = "<REDACTED>".into();
                    }
                }
                empty(store.data().call(Operation::Log {
                    severity,
                    message,
                    fields,
                })?)
            })();
            store.data().record(&result);
            Ok((result,))
        },
    )?;
    if !host.context.grants.prefixes.is_empty() {
        let mut storage = linker.instance("falcone:host/storage@0.2.0")?;
        storage_resource::<Object>(
            &mut storage,
            ["object", "open-object", "read-object", "write-object"],
            false,
        )?;
        storage_resource::<Checkpoint>(
            &mut storage,
            [
                "checkpoint",
                "open-checkpoint",
                "read-checkpoint",
                "write-checkpoint",
            ],
            true,
        )?;
    }
    if !host.context.grants.targets.is_empty() {
        let mut workflows = linker.instance("falcone:host/workflows@0.2.0")?;
        workflows.resource(
            "execution",
            ResourceType::host::<Execution>(),
            |mut store, rep| {
                store.data().enter()?;
                store.data_mut().executions.remove(&rep);
                Ok(())
            },
        )?;
        workflows.func_wrap(
            "start",
            |mut store: StoreContextMut<'_, Host>, (workflow, input): (WasmStr, WasmList<u8>)| {
                store.data().enter()?;
                let result: Result<Resource<Execution>, HostError> = (|| {
                    preflight(&mut store, &[&workflow], &[&input], None, 0)?;
                    if workflow
                        .to_str(&store)
                        .map_err(|_| HostError::Denied)?
                        .len()
                        > EXECUTION_ID_BYTES
                    {
                        return Err(HostError::LimitExceeded);
                    }
                    let mut bytes = Bytes::new(store.data().input_limit());
                    let workflow = string(&workflow, &store, &mut bytes)?;
                    let input = data(&input, &mut store, &mut bytes)?;
                    if !store
                        .data()
                        .context
                        .grants
                        .targets
                        .iter()
                        .any(|target| target == &workflow && !target.contains('*'))
                    {
                        return Err(HostError::Denied);
                    }
                    // Reserve capacity before starting an external workflow so
                    // a full handle table cannot leave an untracked execution.
                    let rep = store.data_mut().handle()?;
                    let Reply::Execution(execution) = store.data().call(Operation::Start {
                        workflow: workflow.clone(),
                        input,
                    })?
                    else {
                        return Err(HostError::Denied);
                    };
                    if execution.len() > EXECUTION_ID_BYTES {
                        return Err(HostError::LimitExceeded);
                    }
                    store
                        .data_mut()
                        .executions
                        .insert(rep, (workflow, execution));
                    Ok(Resource::new_own(rep))
                })();
                store.data().record(&result);
                Ok((result,))
            },
        )?;
        workflows.func_wrap(
            "signal",
            |mut store: StoreContextMut<'_, Host>,
             (handle, name, payload): (Resource<Execution>, WasmStr, WasmList<u8>)| {
                store.data().enter()?;
                let result: Result<(), HostError> = (|| {
                    preflight(&mut store, &[&name], &[&payload], None, 4)?;
                    let mut bytes = Bytes::new(store.data().input_limit());
                    bytes.add(4)?;
                    let name = string(&name, &store, &mut bytes)?;
                    let payload = data(&payload, &mut store, &mut bytes)?;
                    let (workflow, execution) = store
                        .data()
                        .executions
                        .get(&handle.rep())
                        .ok_or(HostError::Denied)?;
                    if !store
                        .data()
                        .context
                        .grants
                        .targets
                        .iter()
                        .any(|target| target == workflow && !target.contains('*'))
                    {
                        return Err(HostError::Denied);
                    }
                    empty(store.data().call(Operation::Signal {
                        execution: execution.clone(),
                        name,
                        payload,
                    })?)
                })();
                store.data().record(&result);
                Ok((result,))
            },
        )?;
    }
    {
        linker.instance("falcone:host/http@0.2.0")?.func_wrap(
            "request",
            |mut store: StoreContextMut<'_, Host>,
             (url, method, headers, body): (WasmStr, WasmStr, WasmList<LazyPair>, WasmList<u8>)| {
                store.data().enter()?;
                let result: Result<super::net::Response, HostError> = (|| {
                    preflight(&mut store, &[&url, &method], &[&body], Some(&headers), 0)?;
                    let mut bytes = Bytes::new(store.data().input_limit());
                    let url = string(&url, &store, &mut bytes)?;
                    let method = string(&method, &store, &mut bytes)?;
                    let headers = pairs(&headers, &mut store, &mut bytes)?;
                    let body = data(&body, &mut store, &mut bytes)?;
                    match store.data().call(Operation::Http(super::net::Request {
                        url, method, headers, body,
                    }))? {
                        Reply::Http(response) => Ok(response),
                        _ => Err(HostError::Denied),
                    }
                })();
                store.data().record(&result);
            Ok((result,))
            },
        )?;
    }
    store.limiter(|host| host);
    // Wasmtime charges lazy cursors as if eagerly lifted. Keep that finite
    // accounting bound tied to guest memory, while our 1 MiB checks below
    // reject before copying. This lets oversized inputs return the WIT error.
    store.set_hostcall_fuel(store.data().contract.value(Field::GuestMemoryBytes) as usize * 16);
    if engine.get_epoch_interruption() {
        // The store owns the ticker until drop, including while a callback runs.
        // A single-shot tick can lose the deadline: Continue(1) is relative to the current
        // epoch, so a racing tick could otherwise be the final guaranteed tick.
        store.data_mut().ticker = Some(EpochTicker::start(engine.clone())?);
        arm_deadline(store, deadline, || {});
    }
    linker.instantiate(store, component)
}

// Only a host-imposed memory refusal is a guest memory-limit outcome. A normal
// module-declared maximum still has WebAssembly's ordinary memory.grow semantics.
impl ResourceLimiter for Host {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.contract.value(Field::GuestMemoryBytes) as usize {
            self.memory_limited = true;
            return Err(wasmtime::Error::msg("guest-memory-limit"));
        }
        self.limits.memory_growing(current, desired, maximum)
    }
    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.memory_limited = true;
        Err(error)
    }
    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.limits.table_growing(current, desired, maximum)
    }
    fn tables(&self) -> usize {
        self.limits.tables()
    }
    fn memories(&self) -> usize {
        self.limits.memories()
    }
    fn instances(&self) -> usize {
        self.limits.instances()
    }
}

const EPOCH_TICK: Duration = Duration::from_millis(5);

struct EpochTicker {
    stop: mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl EpochTicker {
    fn start(engine: Engine) -> wasmtime::Result<Self> {
        Self::start_observed(engine, Instant::now() + EPOCH_TICK, || {})
    }
    fn start_observed(
        engine: Engine,
        first_tick: Instant,
        mut on_tick: impl FnMut() + Send + 'static,
    ) -> wasmtime::Result<Self> {
        let (stop, receive) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("guest-epoch".into())
            .spawn(move || {
                let mut wait = first_tick.saturating_duration_since(Instant::now());
                while matches!(
                    receive.recv_timeout(wait),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    engine.increment_epoch();
                    on_tick();
                    wait = EPOCH_TICK;
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for EpochTicker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn arm_deadline(
    store: &mut Store<Host>,
    deadline: Instant,
    mut before_rearm: impl FnMut() + Send + Sync + 'static,
) {
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |store| {
        if Instant::now() >= deadline || store.data().cancelled.load(Ordering::Acquire) {
            return Ok(wasmtime::UpdateDeadline::Interrupt);
        }
        // Test instrumentation can force a tick in this precise race window.
        // Recurring ticks, rather than the hook or a second wall-clock check,
        // guarantee interruption even when the next deadline becomes current+1.
        before_rearm();
        Ok(wasmtime::UpdateDeadline::Continue(1))
    });
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use crate::host::outcome::{InvocationOutcome, classify};

    const TOLERANCE: Duration = Duration::from_secs(2);

    struct NoBindings;
    impl Bindings for NoBindings {
        fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
            Err(HostError::Denied)
        }
    }

    fn shared_engine_interleaving(recurring: bool) -> (Duration, bool) {
        let mut config = wasmtime::Config::new();
        config.wasm_wide_arithmetic(true).epoch_interruption(true);
        let engine = Engine::new(&config).unwrap();
        let module =
            wasmtime::Module::new(&engine, "(module (func (export \"run\") (loop br 0)))").unwrap();
        let mut store = Store::new(&engine, Host::new(Context::default(), Arc::new(NoBindings)));
        let mut other = Store::new(&engine, ());
        other.set_epoch_deadline(1000);
        let valid = wasmtime::Module::new(
            &engine,
            "(module (func (export \"run\") (result i32) i32.const 42))",
        )
        .unwrap();
        let valid = wasmtime::Instance::new(&mut other, &valid, &[]).unwrap();
        assert_eq!(
            valid
                .get_typed_func::<(), i32>(&mut other, "run")
                .unwrap()
                .call(&mut other, ())
                .unwrap(),
            42
        );
        let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
        let run = instance
            .get_typed_func::<(), ()>(&mut store, "run")
            .unwrap();
        let (checked, check) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        let released = Mutex::new(released);
        let mut first = true;
        let start = Instant::now();
        let deadline = start + Duration::from_millis(100);
        arm_deadline(&mut store, deadline, move || {
            if first {
                first = false;
                checked.send(()).unwrap();
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
        });
        // Another store's tick invokes A's callback before A's wall deadline.
        other.engine().increment_epoch();
        let (done, finished) = mpsc::channel();
        let rescued = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let rescued = rescued.clone();
            let engine = engine.clone();
            scope.spawn(move || {
                check.recv_timeout(Duration::from_secs(5)).unwrap();
                // Start A's timer only after its callback has checked the clock.
                // Its first actual tick is acknowledged before allowing re-arm.
                let (ticked, tick) = mpsc::sync_channel(1);
                let _ticker = if recurring {
                    Some(
                        EpochTicker::start_observed(engine.clone(), deadline, move || {
                            let _ = ticked.try_send(());
                        })
                        .unwrap(),
                    )
                } else {
                    // A single-shot timer at the same absolute guest deadline.
                    // The callback is held by channels, not scheduler sleeps.
                    let (_keep_open, timer) = mpsc::channel::<()>();
                    let _ = timer.recv_timeout(deadline.saturating_duration_since(Instant::now()));
                    engine.increment_epoch();
                    ticked.send(()).unwrap();
                    None
                };
                tick.recv_timeout(Duration::from_secs(5)).unwrap();
                let timer_reached_deadline = Instant::now() >= deadline;
                release.send(()).unwrap();
                if finished.recv_timeout(TOLERANCE).is_err() {
                    // Bound the regression even with the predecessor's single-shot
                    // algorithm. A rescue is an explicit failed deadline verdict.
                    rescued.store(true, Ordering::Release);
                    engine.increment_epoch();
                }
                assert!(
                    timer_reached_deadline,
                    "own timer must tick at its wall-clock deadline inside the callback window"
                );
            });
            let result = run.call(&mut store, ());
            let elapsed = start.elapsed();
            assert_eq!(
                classify(store.data(), result.as_ref().map(|_| ())),
                InvocationOutcome::GuestInterrupted
            );
            let _ = done.send(());
            elapsed
        });
        (start.elapsed(), rescued.load(Ordering::Acquire))
    }

    #[test]
    fn recurring_deadline_survives_shared_engine_check_tick_rearm_race() {
        // Sensitivity control: this exact schedule loses a single-shot tick.
        assert!(shared_engine_interleaving(false).1);
        let (elapsed, rescued) = shared_engine_interleaving(true);
        assert!(!rescued, "a final tick was lost during re-arm");
        assert!(elapsed >= Duration::from_millis(100));
        assert!(elapsed <= Duration::from_millis(100) + TOLERANCE);
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use crate::host::outcome::{InvocationOutcome, classify};

    struct NoBindings;
    impl Bindings for NoBindings {
        fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
            Err(HostError::Denied)
        }
    }

    fn host() -> Host {
        Host::new(Context::default(), Arc::new(NoBindings))
    }

    #[test]
    fn a_call_at_or_after_the_deadline_is_refused_before_it_is_counted() {
        let mut host = host();
        host.set_max_host_calls(0);
        host.set_until(Instant::now() - Duration::from_millis(1));
        assert!(host.enter().is_err());
        assert!(host.late_host_call());
        // Refused before counting: neither counted nor charged to the budget.
        assert_eq!(host.host_calls.load(Ordering::Acquire), 0);
        assert!(!host.host_call_budget_exceeded());
    }

    #[test]
    fn every_entry_counts_and_the_call_after_the_budget_is_refused() {
        let mut host = host();
        host.set_max_host_calls(2);
        host.set_until(Instant::now() + Duration::from_secs(60));
        assert!(host.enter().is_ok());
        assert!(host.enter().is_ok());
        assert!(!host.host_call_budget_exceeded());
        assert!(host.enter().is_err());
        assert!(host.host_call_budget_exceeded());
        assert!(!host.late_host_call());
        assert_eq!(
            classify(&host, Err(&wasmtime::Error::msg("trap"))),
            InvocationOutcome::HostCallBudget
        );
    }

    #[test]
    fn a_late_call_wins_over_the_budget_when_the_outcome_is_chosen() {
        let host = host();
        host.host_call_budget_exceeded
            .store(true, Ordering::Release);
        host.late_host_call.store(true, Ordering::Release);
        assert_eq!(
            classify(&host, Err(&wasmtime::Error::msg("trap"))),
            InvocationOutcome::GuestInterrupted
        );
    }

    #[test]
    fn each_call_is_bounded_by_what_is_left_until_the_deadline() {
        struct Slow;
        impl Bindings for Slow {
            fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
                std::thread::sleep(Duration::from_secs(3));
                Ok(Reply::Empty)
            }
        }
        let mut host = Host::new(Context::default(), Arc::new(Slow));
        let started = Instant::now();
        host.set_until(started + Duration::from_millis(200));
        let result = host.call(Operation::Progress {
            completed: 0,
            total: 0,
            message: String::new(),
        });
        // Not the host-call ceiling (30 s) and not the binding's three seconds.
        assert!(matches!(result, Err(HostError::Timeout)));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }
    #[test]
    fn caught_http_failures_before_sending_succeed_and_sent_failures_are_uncertain() {
        struct Failure {
            dns: bool,
            sent: bool,
        }
        impl Bindings for Failure {
            fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
                unreachable!()
            }
            fn resolve(&self, _: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
                if self.dns {
                    Err(HostError::Cancelled)
                } else {
                    Ok(vec!["8.8.8.8".parse().unwrap()])
                }
            }
            fn http(
                &self,
                _: &Context,
                request: &super::super::net::PinnedRequest,
            ) -> Result<super::super::net::Response, HostError> {
                request.sent(self.sent)?;
                Err(HostError::Cancelled)
            }
        }
        for (dns, sent) in [(true, false), (false, false), (false, true)] {
            let engine = wasmtime::Engine::default();
            let context = Context {
                grants: super::super::Grants {
                    hosts: vec!["allowed.test".into()],
                    ..Default::default()
                },
                ..Default::default()
            };
            let (mut store, instance) = super::instantiate(
                &engine,
                include_str!("../qualification/fixtures/capability-http.wat"),
                Host::new(context, Arc::new(Failure { dns, sent })),
            )
            .unwrap();
            let run = instance
                .get_typed_func::<(u32,), (u32,)>(&mut store, "run")
                .unwrap();
            assert_eq!(run.call(&mut store, (0,)).unwrap(), (4,));
            assert_eq!(
                classify(store.data(), Ok(())),
                if sent {
                    InvocationOutcome::Uncertain
                } else {
                    InvocationOutcome::Success
                }
            );
        }
    }

    #[test]
    fn caught_http_timeouts_before_send_preserve_success() {
        struct Slow {
            dns: bool,
            late_send_refused: Arc<AtomicBool>,
            transport_entered: Arc<AtomicBool>,
        }
        impl Bindings for Slow {
            fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
                unreachable!()
            }
            fn resolve(&self, _: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
                if self.dns {
                    std::thread::sleep(Duration::from_millis(150));
                }
                Ok(vec!["8.8.8.8".parse().unwrap()])
            }
            fn http(
                &self,
                _: &Context,
                request: &super::super::net::PinnedRequest,
            ) -> Result<super::super::net::Response, HostError> {
                self.transport_entered.store(true, Ordering::Release);
                request.sent(false)?;
                std::thread::sleep(Duration::from_millis(150));
                self.late_send_refused
                    .store(request.sent(true).is_err(), Ordering::Release);
                Err(HostError::Timeout)
            }
        }
        for dns in [true, false] {
            let engine = wasmtime::Engine::default();
            let context = Context {
                grants: super::super::Grants {
                    hosts: vec!["allowed.test".into()],
                    ..Default::default()
                },
                ..Default::default()
            };
            let late_send_refused = Arc::new(AtomicBool::new(false));
            let transport_entered = Arc::new(AtomicBool::new(false));
            let mut host = Host::new(
                context,
                Arc::new(Slow {
                    dns,
                    late_send_refused: late_send_refused.clone(),
                    transport_entered: transport_entered.clone(),
                }),
            );
            host.call_timeout = Duration::from_millis(100);
            let (mut store, instance) = super::instantiate(
                &engine,
                include_str!("../qualification/fixtures/capability-http.wat"),
                host,
            )
            .unwrap();
            let run = instance
                .get_typed_func::<(u32,), (u32,)>(&mut store, "run")
                .unwrap();
            assert_eq!(run.call(&mut store, (0,)).unwrap(), (3,));
            assert_eq!(classify(store.data(), Ok(())), InvocationOutcome::Success);
            // Observe the detached helper's late-send result on the test thread.
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(transport_entered.load(Ordering::Acquire), !dns);
            assert_eq!(late_send_refused.load(Ordering::Acquire), !dns);
        }
    }

    #[test]
    fn http_without_grants_instantiates_and_returns_denied() {
        let engine = wasmtime::Engine::default();
        let (mut store, instance) = super::instantiate(
            &engine,
            include_str!("../qualification/fixtures/capability-http.wat"),
            host(),
        )
        .unwrap();
        let run = instance
            .get_typed_func::<(u32,), (u32,)>(&mut store, "run")
            .unwrap();
        assert_eq!(run.call(&mut store, (0,)).unwrap(), (1,));
        assert_eq!(classify(store.data(), Ok(())), InvocationOutcome::Success);
    }

    #[test]
    fn http_deadline_is_ten_seconds_and_caught_timeouts_remain_uncertain() {
        struct Http;
        impl Bindings for Http {
            fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
                unreachable!()
            }
            fn resolve(&self, _: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
                Ok(vec!["8.8.8.8".parse().unwrap()])
            }
            fn http(
                &self,
                _: &Context,
                request: &super::super::net::PinnedRequest,
            ) -> Result<super::super::net::Response, HostError> {
                assert!(
                    request.deadline().saturating_duration_since(Instant::now())
                        <= Duration::from_secs(10)
                );
                if request.method() == "POST" {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Ok(super::super::net::Response {
                    status: 200,
                    headers: vec![],
                    body: vec![],
                })
            }
        }
        let context = Context {
            grants: super::super::Grants {
                hosts: vec!["allowed.test".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut host = Host::new(context, Arc::new(Http));
        let request = |method: &str| {
            Operation::Http(super::super::net::Request {
                url: "https://allowed.test/".into(),
                method: method.into(),
                headers: vec![],
                body: vec![],
            })
        };
        host.set_until(Instant::now() + Duration::from_secs(30));
        assert!(host.call(request("GET")).is_ok());
        host.set_until(Instant::now() + Duration::from_millis(20));
        assert!(matches!(
            host.call(request("POST")),
            Err(HostError::Timeout)
        ));
        assert_eq!(
            classify(&host, Ok(())),
            InvocationOutcome::Uncertain,
            "a guest that catches HTTP_TIMEOUT cannot acknowledge the external effect"
        );
    }
}
