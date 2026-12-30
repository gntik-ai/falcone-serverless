//! Attempt facts, without prices or charging policy. Durations use monotonic nanoseconds.
use crate::api::{Code, Plan, Refusal};
use serde::Serialize;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Timing {
    // None means loading never completed (or never began), not a warm start.
    pub cold_start: Option<bool>,
    pub memory_cache_hit: bool,
    pub load_duration_ns: Option<u128>,
    pub execution_started: Option<Instant>,
}

/// One record per registered attempt. `retry_ordinal` is zero for the first attempt.
/// A null cold-start flag means compilation/loading did not successfully complete.
#[derive(Serialize)]
pub struct AttemptUsage {
    pub event: &'static str,
    pub activation_id: String,
    pub attempt_id: String,
    pub logical_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<crate::api::ActivityIdentity>,
    pub tenant: String,
    pub workspace: String,
    pub function_revision: String,
    pub retry_ordinal: u64,
    pub outcome: &'static str,
    pub cold_start: Option<bool>,
    pub memory_cache_hit: bool,
    pub load_duration_ns: Option<u128>,
    pub execution_duration_ns: u128,
}

impl AttemptUsage {
    pub(super) fn new<T>(plan: &Plan, result: &Result<T, Refusal>, timing: &Timing) -> Self {
        Self {
            event: "wasm_attempt_usage.v1",
            activation_id: plan.activation_id.clone(),
            attempt_id: plan.attempt_id.clone(),
            logical_key: plan.context.invocation_key.clone(),
            activity: plan.activity.clone(),
            tenant: plan.context.tenant.clone(),
            workspace: plan.context.workspace.clone(),
            function_revision: plan.revision.clone(),
            retry_ordinal: plan.attempt_number - 1,
            outcome: match result {
                Ok(_) => "success",
                Err(refusal) if refusal.code() == Code::Cancelled => "cancelled",
                Err(_) => "failed",
            },
            cold_start: timing.cold_start,
            memory_cache_hit: timing.memory_cache_hit,
            load_duration_ns: timing.load_duration_ns,
            execution_duration_ns: timing
                .execution_started
                .map_or(0, |start| start.elapsed().as_nanos()),
        }
    }
}
