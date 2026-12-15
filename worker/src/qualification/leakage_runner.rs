//! Qualification process supervisor, deliberately separate from production dispatch.
use falcone_serverless_worker::leakage;
use std::io::Read;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn main() -> ExitCode {
    run(true)
}
pub fn probes_main() -> ExitCode {
    run(false)
}

fn run(production: bool) -> ExitCode {
    for id in &leakage::CASES[..if production { 9 } else { 8 }] {
        let start = Instant::now();
        let result = std::panic::catch_unwind(|| {
            if *id == "worker-crash" {
                production_crash().map(Some)
            } else {
                leakage::case(id);
                Ok(None)
            }
        });
        let (passed, recovery) = match result {
            Ok(Ok(recovery)) => (true, recovery),
            _ => (false, None),
        };
        println!(
            "{}",
            serde_json::json!({"case_id":id, "result":if passed {"passed"} else {"failed"}, "recovery_ms":recovery, "elapsed_ms":start.elapsed().as_millis(), "fixture_digests":leakage::fixture_digests()})
        );
        if !passed {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn production_crash() -> Result<u128, String> {
    let executable = std::env::current_exe().map_err(|_| "executable")?;
    let mut child = Guard(
        Command::new(executable.with_file_name("execute_api_production"))
            .args([
                "--ignored",
                "--exact",
                "was03_worker_crash_recovers_without_replaying_the_killed_attempt",
                "--nocapture",
            ])
            .env_clear()
            .env(
                "EXECUTE_API_WORKER",
                executable.with_file_name("falcone-serverless-worker"),
            )
            .env(
                "EXECUTE_API_COMPILER",
                executable.with_file_name("artifact-compile-child"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "production-suite-unavailable")?,
    );
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = child.0.try_wait().map_err(|_| "production-wait")? {
            if !status.success() {
                return Err("production-crash-failed".into());
            }
            let mut output = String::new();
            child
                .0
                .stdout
                .take()
                .ok_or("production-stdout")?
                .read_to_string(&mut output)
                .map_err(|_| "production-read")?;
            return output
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|r| r["case_id"] == "worker-crash" && r["result"] == "passed")
                .and_then(|r| r["recovery_ms"].as_u64())
                .map(u128::from)
                .ok_or("production-evidence-absent".into());
        }
        if Instant::now() >= deadline {
            return Err("production-deadline".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
