//! Trusted compile-only executable. The parent sets OS limits before sending stdin.
use std::io::{self, Read, Write};
use std::process::ExitCode;

// The fixed WAS-01 source guard requires all engine use here through a crate alias.
use wasmtime as engine;

fn compiler_pool(threads: usize) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build()
}

fn main() -> ExitCode {
    let mut input = Vec::new();
    // EOF is the protocol barrier: no engine work before the parent applies limits.
    if io::stdin().read_to_end(&mut input).is_err() {
        return ExitCode::from(65);
    }
    let threads = match std::env::args()
        .nth(1)
        .and_then(|value| value.parse::<usize>().ok())
    {
        Some(value @ 1..=8) => value,
        _ => return ExitCode::from(65),
    };
    // Set before creating threads: every compiler thread inherits the lower priority.
    if rustix::process::setpriority_process(None, 10).is_err() {
        return ExitCode::from(65);
    }
    let pool = match compiler_pool(threads) {
        Ok(pool) => pool,
        Err(_) => return ExitCode::from(66),
    };
    let mut config = engine::Config::new();
    // Keep in sync with cache_key::ENGINE_CONFIG; all other options are pinned defaults.
    // Preserve 49.0.5 acceptance: 48 defaults wide arithmetic to disabled.
    config
        .wasm_wide_arithmetic(true)
        .consume_fuel(true)
        .epoch_interruption(true)
        .parallel_compilation(threads > 1);
    let result = pool.install(|| {
        engine::Engine::new(&config).and_then(|engine| engine.precompile_component(&input))
    });
    match result {
        Ok(bytes) => match io::stdout().lock().write_all(&bytes) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(65),
        },
        Err(error) => {
            let message = format!("{error:#}").to_ascii_lowercase();
            if [
                "out of memory",
                "cannot allocate memory",
                "memory allocation",
                "failed to allocate",
                "mmap",
            ]
            .iter()
            .any(|needle| message.contains(needle))
            {
                ExitCode::from(66)
            } else {
                ExitCode::from(65)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn compiler_work_uses_the_explicit_pool_size() {
        for threads in [1, 2, 4, 8] {
            let pool = super::compiler_pool(threads).unwrap();
            pool.install(|| {
                assert_eq!(rayon::current_num_threads(), threads);
                // Nested parallel work must stay in this pool as well.
                rayon::scope(|scope| {
                    for _ in 0..threads {
                        scope.spawn(move |_| assert_eq!(rayon::current_num_threads(), threads));
                    }
                });
            });
        }
    }
}
