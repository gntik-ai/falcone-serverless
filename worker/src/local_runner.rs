//! Local-only capability simulation. Never connects to platform services or the network.
use crate::{api, artifact::supervisor::CompileLimits, cache, host, limits::Limits};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The same versioned grant records as a revision runtime manifest.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    grants: Vec<api::grants::Grant>,
    #[serde(default)]
    imports: Vec<String>,
}
impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| "invalid_local_manifest")?;
        if !api::grants::all_valid(&manifest.grants, api::grants::GrantVersion::V020) {
            return Err("invalid_local_manifest");
        }
        Ok(manifest)
    }
}

#[derive(Default)]
struct Stubs {
    storage: Mutex<HashMap<(bool, String), Vec<u8>>>,
    logs: Mutex<Vec<String>>,
}
impl host::Bindings for Stubs {
    fn call(
        &self,
        _: &host::Context,
        operation: host::Operation,
    ) -> Result<host::Reply, host::HostError> {
        use host::{HostError, Operation, Reply};
        match operation {
            Operation::Log { message, .. } | Operation::Stdout { text: message } => {
                let mut logs = self.logs.lock().unwrap();
                if logs.len() >= 256
                    || logs.iter().map(String::len).sum::<usize>() + message.len()
                        > host::BUFFER_BYTES
                {
                    return Err(HostError::LimitExceeded);
                }
                logs.push(message);
                Ok(Reply::Empty)
            }
            Operation::Read { key, checkpoint } => Ok(Reply::Data(
                self.storage
                    .lock()
                    .unwrap()
                    .get(&(checkpoint, key))
                    .cloned()
                    .unwrap_or_default(),
            )),
            Operation::Write {
                key,
                checkpoint,
                data,
            } => {
                let mut storage = self.storage.lock().unwrap();
                if storage
                    .iter()
                    .map(|((_, key), data)| key.len() + data.len())
                    .sum::<usize>()
                    + key.len()
                    + data.len()
                    > host::BUFFER_BYTES
                {
                    return Err(HostError::LimitExceeded);
                }
                storage.insert((checkpoint, key), data);
                Ok(Reply::Empty)
            }
            Operation::Publish { .. } | Operation::Signal { .. } => Ok(Reply::Empty),
            Operation::Start { .. } => Ok(Reply::Execution("local-execution".into())),
            _ => Err(HostError::Denied),
        }
    }
}

/// Compile only validated raw components through the hosted trusted compiler/cache path.
/// Capability scope enforcement stays in the hosted WIT bindings; HTTP is a denied stub.
pub fn invoke(
    cache: &mut cache::Cache,
    bytes: &[u8],
    params: &[u8],
    manifest: &Manifest,
) -> Result<Value, &'static str> {
    let _: serde_json::Map<String, Value> =
        serde_json::from_slice(params).map_err(|_| "invalid_params")?;
    let stubs = Arc::new(Stubs::default());
    let host = host::Host::with_limits(
        host::Context {
            grants: api::grants::to_host(&manifest.grants),
            ..Default::default()
        },
        stubs.clone(),
        Limits::compatibility(),
    );
    let validated =
        crate::artifact::validate::validate(bytes, 64 * 1024 * 1024).map_err(|e| e.code)?;
    let grants = api::grants::to_host(&manifest.grants);
    if validated.imports.iter().any(|name| {
        !host::import_allowed(name, &grants)
            || (host::import_allowed(name, &host::Grants::default())
                && !manifest.imports.contains(name))
    }) {
        return Err("undeclared_import");
    }
    let loaded = cache
        .compile(
            cache::CONTRACT_VERSION,
            bytes,
            CompileLimits {
                input_bytes: 64 * 1024 * 1024,
                cpu_seconds: 120,
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: Instant::now() + Duration::from_secs(300),
            },
            &host.cancellation(),
        )
        .map_err(|e| e.code)?;
    let execution = host::execute(&loaded, host, params);
    let logs = stubs.logs.lock().unwrap().clone();
    let outcome = crate::adapters::javascript::Outcome::from_execution(execution, logs);
    let result = outcome.result.and_then(|bytes| {
        api::service::legacy_result(&bytes).ok_or_else(|| {
            api::Refusal::new(
                api::Code::ExecutionFailed,
                api::Reason::InvalidHandlerResult,
            )
        })
    });
    Ok(match result {
        Ok(result) => json!({"status":"success", "result":result, "logs":outcome.logs}),
        Err(refusal) => json!({"status":"failure", "result":refusal, "logs":outcome.logs}),
    })
}
