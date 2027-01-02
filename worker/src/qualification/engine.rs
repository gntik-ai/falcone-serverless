//! Wasmtime adapter for the two embedded, import-free qualification fixtures.

use crate::{runner::Mode, settings};
use wasmtime::{Config, Engine, Store, Strategy};

pub fn build_engine() -> Result<Engine, String> {
    let mut config = Config::new();
    config
        .strategy(Strategy::Cranelift)
        .wasm_wide_arithmetic(true)
        .consume_fuel(settings::CONSUME_FUEL)
        .epoch_interruption(settings::EPOCH_INTERRUPTION);
    Engine::new(&config).map_err(|error| error.to_string())
}

pub fn build_store(engine: &Engine, mode: Mode) -> Result<Store<()>, String> {
    let mut store = Store::new(engine, ());
    store
        .set_fuel(if mode == Mode::EpochOnly {
            settings::EPOCH_RUN_FUEL
        } else {
            settings::FUEL_LIMIT
        })
        .map_err(|error| error.to_string())?;
    // FuelOnly must use an engine whose epoch is still zero: Wasmtime adds the
    // delta to the current epoch. The real harness keeps a separate fuel engine.
    store.set_epoch_deadline(if mode == Mode::FuelOnly {
        settings::FUEL_RUN_EPOCH_DEADLINE
    } else {
        settings::EPOCH_DEADLINE_TICKS
    });
    store.epoch_deadline_trap();
    Ok(store)
}

const VALID: &str = include_str!("fixtures/valid.wat");
const INFINITE_LOOP: &str = include_str!("fixtures/infinite_loop.wat");

use crate::{
    outcome::{self, Outcome, ProbeError, RunError, RunResult},
    runner::Harness,
};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use wasmtime::{Instance, Module, Trap};

struct Fixtures {
    valid: Module,
    epoch: Module,
    fuel: Module,
}

pub struct RealHarness {
    // The fuel engine is never ticked. Its maximum deadline is therefore valid
    // even after Standard and EpochOnly have advanced the other engine's epoch.
    engines: Result<(Engine, Engine), String>,
    fixtures: Option<Fixtures>,
    ticker: Option<Ticker>,
}

impl RealHarness {
    pub fn new() -> Self {
        Self {
            engines: build_engine().and_then(|epoch| Ok((epoch, build_engine()?))),
            fixtures: None,
            ticker: None,
        }
    }

    fn module(&self, mode: Mode) -> Result<&Module, String> {
        let fixtures = self.fixtures.as_ref().ok_or("fixtures not compiled")?;
        Ok(match mode {
            Mode::Standard => &fixtures.valid,
            Mode::EpochOnly => &fixtures.epoch,
            Mode::FuelOnly => &fixtures.fuel,
        })
    }
}

impl Harness for RealHarness {
    fn engine_config(&mut self) -> Result<(), String> {
        self.engines.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn compile_valid(&mut self) -> Result<(), String> {
        let (epoch, fuel) = self.engines.as_ref().map_err(Clone::clone)?;
        let compile = |engine: &Engine, source: &str| -> Result<Module, String> {
            let module = Module::new(engine, source).map_err(|error| error.to_string())?;
            if module.imports().len() != 0 {
                return Err("embedded fixture unexpectedly has imports".into());
            }
            Ok(module)
        };
        self.fixtures = Some(Fixtures {
            valid: compile(epoch, VALID)?,
            epoch: compile(epoch, INFINITE_LOOP)?,
            fuel: compile(fuel, INFINITE_LOOP)?,
        });
        Ok(())
    }

    fn load_executable_memory(&mut self) -> Result<(), String> {
        for mode in [Mode::Standard, Mode::EpochOnly, Mode::FuelOnly] {
            let module = self.module(mode)?;
            let mut store = build_store(module.engine(), mode)?;
            Instance::new(&mut store, module, &[]).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn start_ticker(&mut self, tick_ms: u64) -> Result<(), String> {
        if self.ticker.is_some() {
            return Err("epoch ticker already running".into());
        }
        let engine = self.engines.as_ref().map_err(Clone::clone)?.0.clone();
        self.ticker = Some(Ticker::start(engine, tick_ms)?);
        Ok(())
    }

    fn stop_ticker(&mut self) -> Result<(), String> {
        self.ticker.take().ok_or("epoch ticker not running")?.stop()
    }

    fn run(&mut self, mode: Mode) -> RunResult {
        let module = self.module(mode).map_err(RunError::Other)?;
        let mut store = build_store(module.engine(), mode).map_err(RunError::Other)?;
        let instance = Instance::new(&mut store, module, &[]).map_err(run_error)?;
        match mode {
            Mode::Standard => instance
                .get_typed_func::<(), i32>(&mut store, "run")
                .map_err(run_error)?
                .call(&mut store, ())
                .map_err(run_error),
            Mode::EpochOnly | Mode::FuelOnly => instance
                .get_typed_func::<(), ()>(&mut store, "run")
                .map_err(run_error)?
                .call(&mut store, ())
                .map(|()| 0)
                .map_err(run_error),
        }
    }

    fn root_fs_read_only(&mut self) -> Outcome {
        let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok();
        outcome::root_fs_read_only(
            mountinfo.as_deref(),
            write_probe(Path::new("/was01-root-write-probe")),
        )
    }

    fn tmp_writable(&mut self) -> Outcome {
        let stamp = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(stamp) => stamp.as_nanos(),
            Err(error) => return Outcome::failed(error.to_string(), "io"),
        };
        let path = format!("/tmp/was01-write-probe-{}-{stamp}", std::process::id());
        outcome::tmp_writable(round_trip(&DiskStorage, Path::new(&path), &probe_payload()))
    }

    fn non_root_uid(&mut self) -> Outcome {
        let status = fs::read_to_string("/proc/self/status").ok();
        outcome::non_root_uid(status.as_deref())
    }
}

fn run_error(error: wasmtime::Error) -> RunError {
    match error.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => RunError::Interrupt,
        Some(Trap::OutOfFuel) => RunError::OutOfFuel,
        _ => RunError::Other(error.to_string()),
    }
}

fn write_probe(path: &Path) -> Result<(), String> {
    // Never overwrite or remove a preexisting file, even on an unqualified host.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    let write = file.write_all(b"WAS-01\n").and_then(|()| file.flush());
    drop(file);
    // Cleanup cannot turn a successful root write into read-only evidence.
    let _ = fs::remove_file(path);
    write.map_err(|error| error.to_string())
}

/// The storage boundary of the temp-storage probe, so read failures can be injected.
trait ProbeStorage {
    /// Creates the probe file; fails when it already exists.
    fn create_new(&self, path: &Path) -> io::Result<()>;
    fn write(&self, path: &Path, payload: &[u8]) -> io::Result<()>;
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn remove(&self, path: &Path) -> io::Result<()>;
}

struct DiskStorage;

impl ProbeStorage for DiskStorage {
    fn create_new(&self, path: &Path) -> io::Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    }

    fn write(&self, path: &Path, payload: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).open(path)?;
        file.write_all(payload)?;
        file.flush()?;
        file.sync_all()
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

/// Writes `payload` to a new file, reads it back and compares. A file that already
/// existed is never touched; a file this probe created is always removed, and a cleanup
/// failure cannot turn a failed readback into a pass.
fn round_trip(storage: &impl ProbeStorage, path: &Path, payload: &[u8]) -> Result<(), ProbeError> {
    storage
        .create_new(path)
        .map_err(|error| ProbeError::Write(error.to_string()))?;
    let verdict = storage
        .write(path, payload)
        .map_err(|error| ProbeError::Write(error.to_string()))
        .and_then(|()| {
            let read = storage
                .read(path)
                .map_err(|error| ProbeError::Readback(format!("readback failed: {error}")))?;
            if read == payload {
                Ok(())
            } else {
                Err(ProbeError::Readback(
                    "readback differs from the written payload".into(),
                ))
            }
        });
    let _ = storage.remove(path);
    verdict
}

/// 32 bytes from std's randomly keyed hasher; the runner has no rand dependency.
fn probe_payload() -> Vec<u8> {
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |stamp| stamp.as_nanos());
    (0..4u8)
        .flat_map(|lane| {
            RandomState::new()
                .hash_one((std::process::id(), stamp, lane))
                .to_le_bytes()
        })
        .collect()
}

struct Ticker {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Ticker {
    fn start(engine: Engine, tick_ms: u64) -> Result<Self, String> {
        let (stop, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("was01-epoch".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    receiver.recv_timeout(Duration::from_millis(tick_ms))
                {
                    engine.increment_epoch();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    fn stop(&mut self) -> Result<(), String> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "epoch ticker panicked".to_owned())?;
        }
        Ok(())
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn successful_memory_growth_uses_default_zero_per_page_fuel_cost() {
        let engine = super::build_engine().unwrap();
        let module = wasmtime::Module::new(
            &engine,
            "(module (memory 1 101) (func (export \"run\") (result i32) i32.const 100 memory.grow))",
        ).unwrap();
        let mut store = super::build_store(&engine, crate::runner::Mode::Standard).unwrap();
        store.set_fuel(1000).unwrap();
        let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
        let run = instance
            .get_typed_func::<(), i32>(&mut store, "run")
            .unwrap();
        assert_eq!(run.call(&mut store, ()).unwrap(), 1);
        assert_eq!(1000 - store.get_fuel().unwrap(), 3);
    }

    #[test]
    fn failed_memory_growth_returns_minus_one_without_per_page_fuel_charge() {
        let engine = super::build_engine().unwrap();
        for delta in [-1, 60_000] {
            let module = wasmtime::Module::new(
                &engine,
                format!("(module (memory 1 101) (func (export \"run\") (result i32) i32.const {delta} memory.grow))"),
            ).unwrap();
            let mut store = super::build_store(&engine, crate::runner::Mode::Standard).unwrap();
            store.set_fuel(10_000).unwrap();
            let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
            let run = instance
                .get_typed_func::<(), i32>(&mut store, "run")
                .unwrap();
            assert_eq!(run.call(&mut store, ()).unwrap(), -1);
            assert_eq!(10_000 - store.get_fuel().unwrap(), 3);
        }
    }

    use super::*;
    use crate::runner::Mode;

    #[test]
    fn engine_builds_and_stores_have_the_required_fuel_without_instantiation() {
        let engine = build_engine().expect("pinned Cranelift configuration");
        for (mode, expected) in [
            (Mode::Standard, 10_000_000),
            (Mode::FuelOnly, 10_000_000),
            (Mode::EpochOnly, u64::MAX),
        ] {
            let store = build_store(&engine, mode).unwrap();
            assert_eq!(store.get_fuel().unwrap(), expected, "{mode:?}");
        }
    }

    use std::{cell::RefCell, io, path::PathBuf};

    #[derive(Default)]
    struct FakeStorage {
        calls: RefCell<Vec<String>>,
        files: RefCell<Option<Vec<u8>>>,
        exists: bool,
        write_error: bool,
        read_error: bool,
        corrupt: bool,
        remove_error: bool,
    }

    impl ProbeStorage for FakeStorage {
        fn create_new(&self, _: &Path) -> io::Result<()> {
            self.calls.borrow_mut().push("create".into());
            if self.exists {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            *self.files.borrow_mut() = Some(Vec::new());
            Ok(())
        }
        fn write(&self, _: &Path, payload: &[u8]) -> io::Result<()> {
            self.calls.borrow_mut().push("write".into());
            if self.write_error {
                return Err(io::Error::other("no space left"));
            }
            *self.files.borrow_mut() = Some(payload.to_vec());
            Ok(())
        }
        fn read(&self, _: &Path) -> io::Result<Vec<u8>> {
            self.calls.borrow_mut().push("read".into());
            if self.read_error {
                return Err(io::Error::other("input/output error"));
            }
            let mut bytes = self.files.borrow().clone().unwrap();
            if self.corrupt {
                bytes[0] ^= 0xff;
            }
            Ok(bytes)
        }
        fn remove(&self, _: &Path) -> io::Result<()> {
            self.calls.borrow_mut().push("remove".into());
            *self.files.borrow_mut() = None;
            if self.remove_error {
                Err(io::Error::other("busy"))
            } else {
                Ok(())
            }
        }
    }

    const PAYLOAD: &[u8] = b"0123456789abcdef0123456789abcdef";

    #[test]
    fn matching_round_trip_writes_reads_then_removes() {
        let storage = FakeStorage::default();
        assert_eq!(round_trip(&storage, Path::new("/p"), PAYLOAD), Ok(()));
        assert_eq!(
            *storage.calls.borrow(),
            ["create", "write", "read", "remove"]
        );
    }

    #[test]
    fn read_error_and_mismatch_are_readback_failures() {
        for storage in [
            FakeStorage {
                read_error: true,
                ..FakeStorage::default()
            },
            FakeStorage {
                corrupt: true,
                ..FakeStorage::default()
            },
        ] {
            let error = round_trip(&storage, Path::new("/p"), PAYLOAD).unwrap_err();
            assert!(matches!(error, ProbeError::Readback(_)), "{error:?}");
            assert_eq!(storage.calls.borrow().last().unwrap(), "remove");
            let outcome = outcome::tmp_writable(Err(error));
            assert_eq!(outcome.status, outcome::Status::Failed);
            assert_eq!(outcome.error_class, Some("posture"));
        }
    }

    #[test]
    fn write_and_open_errors_stay_io_and_skip_the_readback() {
        let storage = FakeStorage {
            write_error: true,
            ..FakeStorage::default()
        };
        let error = round_trip(&storage, Path::new("/p"), PAYLOAD).unwrap_err();
        assert!(matches!(error, ProbeError::Write(_)));
        assert_eq!(*storage.calls.borrow(), ["create", "write", "remove"]);
        assert_eq!(outcome::tmp_writable(Err(error)).error_class, Some("io"));
    }

    #[test]
    fn a_preexisting_file_is_neither_overwritten_nor_removed() {
        let storage = FakeStorage {
            exists: true,
            ..FakeStorage::default()
        };
        let error = round_trip(&storage, Path::new("/p"), PAYLOAD).unwrap_err();
        assert!(matches!(error, ProbeError::Write(_)));
        assert_eq!(*storage.calls.borrow(), ["create"]);
    }

    #[test]
    fn cleanup_failure_cannot_change_the_verdict() {
        let ok = FakeStorage {
            remove_error: true,
            ..FakeStorage::default()
        };
        assert_eq!(round_trip(&ok, Path::new("/p"), PAYLOAD), Ok(()));
        let corrupt = FakeStorage {
            remove_error: true,
            corrupt: true,
            ..FakeStorage::default()
        };
        assert!(matches!(
            round_trip(&corrupt, Path::new("/p"), PAYLOAD),
            Err(ProbeError::Readback(_))
        ));
    }

    #[test]
    fn real_round_trip_in_a_temp_dir_passes_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("was01-probe-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path: PathBuf = dir.join("probe");
        let payload = probe_payload();
        assert_eq!(payload.len(), 32);
        assert_ne!(payload, probe_payload(), "payload must be random per call");
        assert_eq!(round_trip(&DiskStorage, &path, &payload), Ok(()));
        assert!(!path.exists());
        // A preexisting file survives untouched and fails the probe as a write error.
        fs::write(&path, b"keep").unwrap();
        assert!(matches!(
            round_trip(&DiskStorage, &path, &payload),
            Err(ProbeError::Write(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        fs::remove_dir_all(&dir).unwrap();
    }
}
