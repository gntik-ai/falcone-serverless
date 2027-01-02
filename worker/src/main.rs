//! Falcone serverless execution worker.
//!
//! Explicit local handler execution; no runtime adapter or platform routing.

#[cfg_attr(not(test), allow(dead_code))]
mod checkpoint;

mod config;

// SECRETS-R4: every heap block of the worker is zeroed before it is released (ADR 0015).
mod wiping_alloc;

#[global_allocator]
static ALLOCATOR: wiping_alloc::Wiping<std::alloc::System> =
    wiping_alloc::Wiping(std::alloc::System);

// Not wired into the running worker yet (OBS-02.t1); emission lands in later tasks.
// Test-only so the release image context (worker/src only) need not contain docs/.
#[cfg(test)]
mod metrics;

#[cfg(test)]
mod oci_execution_profile;

/// The worker's build identity, reported by `--version`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Run CLI arguments excluding the executable name, including explicit execution.
pub fn run(args: &[std::ffi::OsString]) -> i32 {
    // serve runs indefinitely; a lifetime stderr lock would block attempt facts emitted
    // by the connection threads. Each write acquires its own stream lock instead.
    run_with_io(args, &mut std::io::stdout(), &mut std::io::stderr())
}

/// CLI I/O boundary, also usable in-process without redirecting global streams.
pub fn run_with_io(
    args: &[std::ffi::OsString],
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    match command(args, stdout) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            1
        }
    }
}

fn command(args: &[std::ffi::OsString], stdout: &mut dyn std::io::Write) -> Result<(), String> {
    let output = match args {
        [] => format!("falcone-serverless-worker {}", version()),
        [flag] if flag == "--version" => format!("falcone-serverless-worker {}", version()),
        [flag, path] if flag == "--check-config" => {
            let path = std::path::Path::new(path);
            let input = std::fs::read_to_string(path)
                .map_err(|error| format!("read config {}: {error}", path.display()))?;
            let config = config::load_from_str(&input)?;
            serde_json::to_string_pretty(&config.effective()?).map_err(|error| error.to_string())?
        }
        [command, path] if command == "serve" => {
            return serve_command(std::path::Path::new(path));
        }
        [command, component, params, manifest] if command == "local-run" => {
            let read = |path: &std::ffi::OsStr, limit: u64| -> Result<Vec<u8>, String> {
                use std::io::Read;
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .map_err(|_| "input_unavailable")?
                    .take(limit + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "input_unavailable")?;
                if bytes.len() as u64 > limit {
                    return Err("buffer_limit_exceeded".into());
                }
                Ok(bytes)
            };
            let manifest =
                falcone_serverless_worker::local_runner::Manifest::parse(&read(manifest, 16384)?)?;
            let bytes = read(component, 64 * 1024 * 1024)?;
            let params = read(params, falcone_serverless_worker::host::BUFFER_BYTES as u64)?;
            let compiler = std::env::current_exe()
                .map_err(|_| "compile_failed")?
                .with_file_name("artifact-compile-child");
            let scratch = Scratch::new()?;
            let mut cache = falcone_serverless_worker::cache::Cache::new(&scratch.0, compiler)
                .map_err(|e| e.code)?;
            let envelope = falcone_serverless_worker::local_runner::invoke(
                &mut cache, &bytes, &params, &manifest,
            )?;
            return writeln!(stdout, "{envelope}").map_err(|_| "output_unavailable".into());
        }
        [command, component, params] if command == "execute" => {
            return execute_command(component, params, None, stdout);
        }
        [command, component, params, limits] if command == "execute" => {
            return execute_command(component, params, Some(limits), stdout);
        }
        _ => {
            return Err(
                "usage: falcone-serverless-worker [--version | --check-config PATH | serve CONFIG | execute COMPONENT PARAMS [LIMITS] | local-run COMPONENT PARAMS MANIFEST]".into(),
            );
        }
    };
    writeln!(stdout, "{output}").map_err(|error| error.to_string())
}

/// Serves the execution API: the execute listener on `listen_port` and the control listener
/// on `control_port`, with independent probes on `probe_port`. Returns if startup fails.
fn serve_command(path: &std::path::Path) -> Result<(), String> {
    use falcone_serverless_worker::{api::Ceilings, server};
    use std::net::{Ipv4Addr, SocketAddr};
    let input = std::fs::read_to_string(path)
        .map_err(|error| format!("read config {}: {error}", path.display()))?;
    let config = config::load_from_str(&input)?;
    let compiler = std::env::current_exe()
        .map_err(|_| "compile_failed")?
        .with_file_name("artifact-compile-child");
    let mut server_config = server::ServerConfig::new(
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.listen_port)),
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.control_port())),
        config.concurrency as usize,
        Ceilings {
            max_memory_bytes: config.max_memory_bytes,
            max_wall_clock_ms: config.max_wall_clock_ms,
        },
        std::path::PathBuf::from(&config.cache_path),
        compiler,
    );
    server_config.probe = Some(server::ProbeConfig {
        addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.probe_port)),
        startup_path: config.startup_probe_path.clone(),
        readiness_path: config.readiness_probe_path.clone(),
    });
    server_config.metrics_addr = Some(SocketAddr::from((
        Ipv4Addr::UNSPECIFIED,
        config.metrics_port,
    )));
    server_config.compile_threads = config.compile_threads();
    server_config.ready_after_prepare = config.ready_after_prepare();
    server_config.cache_unused_after = config.cache_unused_after();
    server_config.cache_max_bytes = config.cache_max_bytes();
    (
        server_config.memory_cache_count,
        server_config.memory_cache_bytes,
    ) = config.memory_cache_limits();
    server_config.secrets_endpoint = config.secrets_endpoint();
    if server_config.secrets_endpoint.is_some() {
        // Before the listeners, and so before any value is fetched.
        protect_secret_memory()?;
    }
    server_config.interactive_profiles = config.interactive_profiles.clone();
    server_config.job_profiles = config.job_profiles.clone();
    server_config.service_identity = Some(
        config
            .service_identity
            .clone()
            .ok_or("service_identity: required to serve")?,
    );
    let platform = std::sync::Arc::new(
        server::LocalPlatform::new(config.artifact_path())
            .with_trust_roots(config.artifact_trust_roots_path()),
    );
    let _server = server::Server::start(server_config, platform)
        .map_err(|error| format!("start listeners: {error}"))?;
    loop {
        std::thread::park();
    }
}

/// Secret values are kept in memory only: a crash must not write them out. A process that is
/// not dumpable is dumped neither to a file nor to a `core_pattern` pipe, whose collector the
/// core file limit does not stop. The limit is set to zero as well.
fn protect_secret_memory() -> Result<(), String> {
    use rustix::process::{
        DumpableBehavior, Resource, Rlimit, dumpable_behavior, set_dumpable_behavior, setrlimit,
    };
    const FAILED: &str = "secrets_endpoint: cannot protect secret memory from core dumps";
    set_dumpable_behavior(DumpableBehavior::NotDumpable).map_err(|_| FAILED)?;
    if dumpable_behavior().map_err(|_| FAILED)? != DumpableBehavior::NotDumpable {
        return Err(FAILED.into());
    }
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    setrlimit(Resource::Core, none).map_err(|_| FAILED.into())
}

fn execute_command(
    component: &std::ffi::OsStr,
    params: &std::ffi::OsStr,
    limits_path: Option<&std::ffi::OsStr>,
    stdout: &mut dyn std::io::Write,
) -> Result<(), String> {
    use falcone_serverless_worker::{
        artifact::supervisor::CompileLimits,
        cache::{CONTRACT_VERSION, Cache},
        host,
        limits::{Field, Limits},
    };
    use std::io::Read;
    struct Denied;
    impl host::Bindings for Denied {
        fn call(
            &self,
            _: &host::Context,
            _: host::Operation,
        ) -> Result<host::Reply, host::HostError> {
            Err(host::HostError::Denied)
        }
    }
    let limits = match limits_path {
        Some(path) => {
            let input = read_bounded(path, 16384)?;
            Limits::parse(std::str::from_utf8(&input).map_err(|_| "invalid_limits")?)
                .map_err(|_| "invalid_limits")?
        }
        None => Limits::compatibility(),
    };
    fn read_bounded(path: &std::ffi::OsStr, limit: usize) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|_| "input_unavailable")?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "input_unavailable")?;
        if bytes.len() > limit {
            return Err("buffer_limit_exceeded".into());
        }
        Ok(bytes)
    }
    let params = read_bounded(params, limits.value(Field::HostToGuestBytes) as usize)?;
    let bytes = read_bounded(component, 64 * 1024 * 1024)?;
    // Resolve the platform compiler beside this trusted executable; no request
    // parameter or PATH lookup can select a tenant executable.
    let compiler = std::env::current_exe()
        .map_err(|_| "compile_failed")?
        .with_file_name("artifact-compile-child");
    let scratch = Scratch::new()?;
    let mut cache = Cache::new(&scratch.0, compiler).map_err(|error| error.code)?;
    // Explicit local-command budgets, separate from the guest invocation clock.
    // Deployment profile selection remains the runtime adapter's responsibility.
    let compile_limits = CompileLimits {
        input_bytes: 64 * 1024 * 1024,
        cpu_seconds: 120,
        memory_bytes: 4 * 1024 * 1024 * 1024,
        wall_clock_deadline: std::time::Instant::now() + std::time::Duration::from_secs(300),
    };
    let host = host::Host::with_limits(
        host::Context::default(),
        std::sync::Arc::new(Denied),
        limits,
    );
    let loaded = cache
        .compile(
            CONTRACT_VERSION,
            &bytes,
            compile_limits,
            &host.cancellation(),
        )
        .map_err(|error| error.code)?;
    let result = host::execute(&loaded, host, &params)
        .result
        .map_err(|error| error.code.to_owned())?;
    stdout
        .write_all(&result)
        .map_err(|_| "output_unavailable".into())
}

/// A private process-owned cache directory; no cache authority survives exit.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        use ring::rand::SecureRandom;
        use std::os::unix::fs::DirBuilderExt;
        let mut nonce = [0; 16];
        ring::rand::SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "trusted_cache_unavailable")?;
        let path = std::env::temp_dir().join(format!(
            "falcone-execute-{:032x}",
            u128::from_be_bytes(nonce)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| "trusted_cache_unavailable")?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    std::process::exit(run(&args));
}

#[cfg(test)]
mod tests {
    use super::{protect_secret_memory, version};

    #[test]
    fn a_process_that_holds_secrets_is_not_dumpable() {
        use rustix::process::{DumpableBehavior, dumpable_behavior};
        protect_secret_memory().unwrap();
        assert!(dumpable_behavior().unwrap() == DumpableBehavior::NotDumpable);
        // The process still reads itself and starts its compile child.
        for own in ["status", "stat", "maps", "mountinfo", "cgroup", "limits"] {
            let read = std::fs::read_to_string(format!("/proc/self/{own}"));
            assert!(!read.unwrap().is_empty(), "{own}");
        }
        assert!(std::fs::read_dir("/proc/self/fd").unwrap().count() > 0);
        std::env::current_exe().unwrap();
        let child = std::process::Command::new("/bin/true").status();
        assert!(child.unwrap().success());
    }

    #[test]
    fn version_is_the_crate_version() {
        assert_eq!(version(), "0.1.0");
    }
}
