//! One execution, from admission to its result envelope.
//!
//! The absolute deadline `until` is computed once, at admission, from the shortest of the
//! request's own deadline, the projection's `timeout_ms` and the worker's wall-clock limit
//! for HTTP executions. Jobs instead use their configured profile max_runtime.
//! Invocation steps, the guest's epoch deadline and every host call take `until` itself.
//! Compilation has a separate worker budget so an expired caller cannot discard its result.
//!
//! Every outcome is chosen with `until` and the cancel flag first. A step that ends after
//! `until` is a timeout, and one that ends after a cancel is a cancellation, whatever it
//! returned and whether or not capacity was also exhausted.

use super::platform::{Capturing, Secret};
use super::redact::{Logs, Redactor};
use super::supervise::{self, Left};
use super::{Permit, Shared};
use crate::api::{self, Code, ExecutionLimits, Reason, Refusal};
use crate::host::secrets::Scrubbed;
use crate::host::{self, outcome::InvocationOutcome, secrets::SecretValues};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Runs one execute request body and returns the HTTP status and the response body. The
/// execution slot is released before the response is written.
pub(super) fn execute(shared: &Arc<Shared>, body: &[u8], slot: Permit) -> (u16, Vec<u8>) {
    let request = match api::parse_request(body) {
        Ok(request) => request,
        Err(rejection) => {
            shared.platform.rejected(&rejection.refusal());
            return rejection.response();
        }
    };
    // Admission: the one place `until` is computed.
    let admitted = Instant::now();
    let now_millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let plan = request.plan();
    // The dispatcher service token conveys no tenant persona. Pool configuration
    // supplies scope; authenticated request fields must agree before any binding/load.
    if shared.identity.as_ref().is_none_or(|v| {
        plan.context.tenant != v.config.tenant || plan.context.workspace != v.config.workspace
    }) {
        return (
            401,
            br#"{"code":"unauthorized","reason":"pool_scope_mismatch"}"#.to_vec(),
        );
    }
    if !plan.is_job
        && shared
            .config
            .interactive_profiles
            .as_ref()
            .is_some_and(|profiles| !profiles.contains(&plan.profile))
    {
        let refusal = Refusal::new(Code::RuntimeModeNotSupported, Reason::ProfileNotAdmitted);
        shared.platform.rejected(&refusal);
        return request.failure(refusal, Vec::new());
    }
    let limits = match request.execution_limits(shared.config.ceilings) {
        Ok(limits) => limits,
        Err(refusal) => return request.failure(refusal, Vec::new()),
    };
    let until = if plan.is_job {
        let Some(max_runtime) = shared.config.job_profiles.limit(&plan.profile, false) else {
            return request.failure(
                Refusal::new(Code::InvalidRequest, Reason::JobProfileNotConfigured),
                Vec::new(),
            );
        };
        admitted + Duration::from_millis(max_runtime)
    } else {
        admitted
            + limits.timeout.min(Duration::from_millis(
                plan.request_deadline_millis.saturating_sub(now_millis),
            ))
    };
    let Some(registration) = shared.register((plan.activation_id.clone(), plan.attempt_id.clone()))
    else {
        // The deadline outranks an admission refusal: a duplicate of a running attempt whose
        // own deadline has already passed is a timeout, not busy.
        let refusal = match Instant::now() >= until {
            true => left(Left::Timeout),
            false => Refusal::new(Code::Busy, Reason::AtCapacity),
        };
        return request.failure(refusal, Vec::new());
    };
    let cancel = registration.entry.cancel.clone();
    // Building the matcher holds the slot, so it ends at the same `until` and at a cancel. An
    // interrupted build fails closed, and the step that follows reports the interruption.
    #[cfg(any(test, feature = "qualification-hooks"))]
    let hooks = shared.hooks.clone();
    let claims = plan.secrets.iter().map(|claim| {
        #[cfg(any(test, feature = "qualification-hooks"))]
        hooks.build(&cancel);
        claim.as_str()
    });
    let logs = Arc::new(Mutex::new(Logs::new(Redactor::new(claims, until, &cancel))));
    let mut timing = super::usage::Timing::default();
    let mut ended = run(shared, &plan, limits, until, &cancel, &logs, &mut timing);
    if plan.is_job && Instant::now() >= until {
        ended = Err(failed(Reason::MaxRuntimeExceeded));
    }
    shared
        .platform
        .usage(&super::usage::AttemptUsage::new(&plan, &ended, &timing));
    // Every exit path takes its log lines from the redacting collector, here and only here.
    let lines = logs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish();
    let response = match ended {
        Ok(handler) => request.success(&handler, lines),
        Err(refusal) => request.failure(refusal, lines),
    };
    drop(registration);
    drop(slot);
    response
}

fn left(left: Left) -> Refusal {
    match left {
        Left::Timeout => Refusal::new(Code::Timeout, Reason::DeadlineExceeded),
        Left::Cancelled => Refusal::new(Code::Cancelled, Reason::CancelRequested),
        Left::Busy => Refusal::new(Code::Busy, Reason::AtCapacity),
    }
}

fn failed(reason: Reason) -> Refusal {
    Refusal::new(Code::ExecutionFailed, reason)
}

fn run(
    shared: &Arc<Shared>,
    plan: &api::Plan,
    limits: ExecutionLimits,
    until: Instant,
    cancel: &Arc<AtomicBool>,
    logs: &Arc<Mutex<Logs>>,
    timing: &mut super::usage::Timing,
) -> Result<Scrubbed<u8>, Refusal> {
    // The prepared component is not removed before this execution ends.
    let _held = super::sweep::Held::new(shared, &plan.artifact_digest);
    // 1. The artifact, from the platform.
    let platform = shared.platform.clone();
    let digest = plan.artifact_digest.clone();
    let bytes = supervise::step(&shared.abandoned, until, cancel, move |_| {
        platform.artifact(&digest)
    })
    .map_err(left)?
    .map_err(|_| failed(Reason::ArtifactUnavailable))?;
    // Authenticate on every attempt, including cache hits, before compilation or loading.
    let platform = shared.platform.clone();
    let revision = plan.revision.clone();
    let digest = plan.artifact_digest.clone();
    let bytes = supervise::step(&shared.abandoned, until, cancel, move |_| {
        if platform.verify_artifact(&revision, &digest, &bytes) {
            Ok(bytes)
        } else {
            platform.artifact_rejected(&revision, &digest);
            Err(Refusal::new(
                Code::ArtifactSignatureInvalid,
                Reason::ArtifactSignatureInvalid,
            ))
        }
    })
    .map_err(left)??;
    // 2. Join worker-owned compilation without retaining a supervised-step unit.
    let load_started = Instant::now();
    let load_result = (|| {
        // Declarations are revision-specific, even when compilation is shared by digest.
        #[cfg(any(test, feature = "qualification-hooks"))]
        shared
            .cache()
            .hooks()
            .validations
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let input = bytes.clone();
        let expected = plan.artifact_digest.clone();
        let imports = plan.imports.clone();
        let cache = shared.cache();
        let cached = supervise::step(&shared.abandoned, until, cancel, move |_| {
            #[cfg(any(test, feature = "qualification-hooks"))]
            cache
                .hooks()
                .reach(crate::cache::hooks::Stage::InvocationValidate);
            let validated =
                crate::artifact::validate::validate(&input, 64 * 1024 * 1024).map_err(|error| {
                    if error.code == "undeclared_import" {
                        Refusal::new(Code::UndeclaredImport, Reason::ImportNotDeclared)
                    } else {
                        failed(Reason::ArtifactRejected)
                    }
                })?;
            use sha2::{Digest, Sha256};
            if format!("sha256:{:x}", Sha256::digest(&input)) != expected {
                return Err(failed(Reason::ArtifactRejected));
            }
            if validated
                .imports
                .iter()
                .any(|import| !imports.contains(import))
            {
                return Err(Refusal::new(
                    Code::UndeclaredImport,
                    Reason::ImportNotDeclared,
                ));
            }
            Ok(cache.lookup(validated.artifact_digest))
        })
        .map_err(left)??;
        let loaded = if let Some(loaded) = cached {
            Ok(Ok(loaded))
        } else {
            let ticket = shared
                .compilations
                .enqueue(plan.artifact_digest.clone(), bytes)
                .map_err(|code| {
                    if let Some(expired) = supervise::expired(until, cancel) {
                        left(expired)
                    } else if code == "compile_cancelled" {
                        failed(Reason::InternalError)
                    } else {
                        left(Left::Busy)
                    }
                })?;
            #[cfg(any(test, feature = "qualification-hooks"))]
            shared
                .hooks
                .compilation_waits
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            ticket.wait(until, cancel)
        };
        loaded.map_err(left)
    })();
    timing.load_duration_ns = Some(load_started.elapsed().as_nanos());
    let loaded = load_result?;
    let loaded = loaded.map_err(|code| failed(compilation_reason(code)))?;
    timing.cold_start = Some(!loaded.cache_hit);
    // 3. Setup: binding the credential, under the same deadline and cancel flag.
    let platform = shared.platform.clone();
    let context = plan.context.clone();
    let credential = Secret::new(plan.credential.clone());
    #[cfg(any(test, feature = "qualification-hooks"))]
    let hooks = shared.hooks.clone();
    let bindings = supervise::step(&shared.abandoned, until, cancel, move |_| {
        #[cfg(any(test, feature = "qualification-hooks"))]
        hooks.setup();
        platform.bind(&context, credential)
    })
    .map_err(left)?
    .map_err(|_| failed(Reason::InternalError))?;
    // 4. The values of the secrets the revision names, fetched for this attempt only and
    // handed to the redactor before any guest code runs.
    let secrets = if plan.secret_refs.is_empty() {
        None
    } else {
        Some(secrets(shared, plan, until, cancel, logs)?)
    };
    // 5. The guest. Its host carries `until`, the cancel flag and the revision's budgets.
    let capturing = Arc::new(Capturing {
        inner: bindings,
        logs: logs.clone(),
    });
    let mut host = host::Host::with_limits(plan.context.clone(), capturing, limits.limits);
    host.set_cancellation(cancel.clone());
    host.set_until(until);
    host.set_fuel(limits.fuel);
    host.set_max_host_calls(limits.max_host_calls);
    if let Some(secrets) = secrets {
        host.set_secrets(secrets);
    }
    // No guest starts at or after `until`, or after a cancel.
    if let Some(stop) = supervise::expired(until, cancel) {
        return Err(left(stop));
    }
    timing.execution_started = Some(Instant::now());
    let prepared = match host::Prepared::new(&loaded, host) {
        Ok(prepared) => prepared,
        Err(execution) => return redacted(outcome(execution, logs, until, cancel), logs),
    };
    // Instantiation is done and the handler is about to be invoked: the last point at which
    // `until` or a cancel keeps guest code from starting.
    if let Some(stop) = supervise::expired(until, cancel) {
        return Err(left(stop));
    }
    #[cfg(any(test, feature = "qualification-hooks"))]
    shared.hooks.guest_start();
    redacted(
        outcome(prepared.call(&plan.params), logs, until, cancel),
        logs,
    )
}

/// The handler result without the attempt's secret values.
fn redacted(
    ended: Result<Scrubbed<u8>, Refusal>,
    logs: &Arc<Mutex<Logs>>,
) -> Result<Scrubbed<u8>, Refusal> {
    ended.map(|bytes| {
        logs.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .redact_result(bytes)
    })
}

/// Fetches the attempt's secret values and protects them in its output. Every failure is the
/// one `SECRET_UNAVAILABLE`, which names no secret.
fn secrets(
    shared: &Arc<Shared>,
    plan: &api::Plan,
    until: Instant,
    cancel: &Arc<AtomicBool>,
    logs: &Arc<Mutex<Logs>>,
) -> Result<SecretValues, Refusal> {
    let unavailable = || Refusal::new(Code::SecretUnavailable, Reason::SecretUnavailable);
    let endpoint = shared
        .config
        .secrets_endpoint
        .clone()
        .ok_or_else(unavailable)?;
    // Without the signed form there is nothing Falcone could authenticate.
    let token = Secret::new(plan.signed_credential.clone().ok_or_else(unavailable)?);
    let claims = Secret::new(plan.credential.clone());
    let refs = plan.secret_refs.clone();
    let protected = logs.clone();
    supervise::step(&shared.abandoned, until, cancel, move |abandoned| {
        let values = super::secrets::fetch(
            &endpoint,
            claims.expose(),
            token.expose(),
            &refs,
            until,
            &abandoned,
        )
        .ok_or_else(unavailable)?;
        // A value the redactor cannot protect is never handed to the guest.
        protected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .protect(values.values(), until, &abandoned)
            .then_some(values)
            .ok_or_else(unavailable)
    })
    .map_err(left)?
    // The deadline and a cancel outrank what the fetch returned.
    .map_err(|refusal| supervise::expired(until, cancel).map_or(refusal, left))
}

/// Maps what the guest did to the handler bytes or the failure.
///
/// A host call that was cut off by `until` or a cancel may have left a mutation that still
/// commits, which the engine reports as `Uncertain`. At this boundary the interruption wins:
/// the answer is retryable `timeout` or uncertain `cancelled`.
fn outcome(
    execution: host::Execution,
    logs: &Arc<Mutex<Logs>>,
    until: Instant,
    cancel: &AtomicBool,
) -> Result<Scrubbed<u8>, Refusal> {
    // A result that a failure discards is overwritten too.
    let result = execution.result.map(Scrubbed);
    match execution.outcome {
        InvocationOutcome::GuestInterrupted => return Err(left(Left::Timeout)),
        InvocationOutcome::Cancelled => return Err(left(Left::Cancelled)),
        InvocationOutcome::GuestMemoryLimit => return Err(failed(Reason::MemoryBudgetExceeded)),
        InvocationOutcome::FuelExhausted => return Err(failed(Reason::FuelExhausted)),
        InvocationOutcome::HostCallBudget => return Err(failed(Reason::HostCallBudgetExceeded)),
        InvocationOutcome::BufferLimit => return Err(failed(Reason::BufferLimitExceeded)),
        InvocationOutcome::Uncertain => {
            return Err(match supervise::expired(until, cancel) {
                Some(stop) => left(stop),
                None => failed(Reason::UncertainSideEffects),
            });
        }
        InvocationOutcome::Success | InvocationOutcome::Failed => {}
    }
    match result {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            // The guest's own message is a log line, redacted like every other.
            if let Some(message) = &error.message {
                logs.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push_guest("handler error: ", message);
            }
            Err(failed(match error.code {
                "handler_failed" => Reason::HandlerFailed,
                "invalid_input" => Reason::InvalidInput,
                "handler_trapped" => Reason::GuestTrapped,
                "instantiation_failed" | "missing_handler_export" | "invalid_handler_signature" => {
                    Reason::InstantiationFailed
                }
                _ => Reason::InternalError,
            }))
        }
    }
}

fn compilation_reason(code: &str) -> Reason {
    match code {
        "trusted_cache_unavailable"
        | "compile_cancelled"
        | "compile_deadline_exceeded"
        | "compile_cpu_limit_exceeded"
        | "compile_memory_limit_exceeded"
        | "internal_error" => Reason::InternalError,
        _ => Reason::ArtifactRejected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_budget_exhaustion_is_internal_error() {
        for code in [
            "compile_deadline_exceeded",
            "compile_cpu_limit_exceeded",
            "compile_memory_limit_exceeded",
        ] {
            assert!(matches!(compilation_reason(code), Reason::InternalError));
        }
        assert!(matches!(
            compilation_reason("invalid_module"),
            Reason::ArtifactRejected
        ));
    }
}
