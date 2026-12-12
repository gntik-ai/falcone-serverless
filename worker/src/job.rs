//! Bounded job policy shared by worker configuration and the OCI shim contract.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Maximum configurable job lifetime: thirty days, in milliseconds.
pub const MAX_RUNTIME_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct JobProfiles(pub BTreeMap<String, ModeLimits>);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeLimits {
    pub wasm: RuntimeLimit,
    pub oci: RuntimeLimit,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLimit {
    /// A finite, positive number of milliseconds; never an HTTP deadline.
    pub max_runtime: u64,
}

impl JobProfiles {
    pub fn validate(&self) -> Result<(), String> {
        if self.0.is_empty() {
            return Err("job_profiles: at least one profile is required".into());
        }
        for (profile, modes) in &self.0 {
            if profile.trim().is_empty()
                || [&modes.wasm, &modes.oci]
                    .iter()
                    .any(|limit| !(1..=MAX_RUNTIME_MS).contains(&limit.max_runtime))
            {
                return Err("job_profiles: max_runtime must be in 1..=2592000000 ms for each profile and mode".into());
            }
        }
        Ok(())
    }

    pub fn limit(&self, profile: &str, oci: bool) -> Option<u64> {
        let modes = self.0.get(profile)?;
        let limit = if oci { &modes.oci } else { &modes.wasm };
        (1..=MAX_RUNTIME_MS)
            .contains(&limit.max_runtime)
            .then_some(limit.max_runtime)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_mode_requires_a_finite_positive_limit() {
        for bad in [
            json!({}),
            json!({"max_runtime": 0}),
            json!({"max_runtime": u64::MAX}),
            json!({"max_runtime": "unbounded"}),
            json!({"max_runtime": null}),
        ] {
            for mode in ["wasm", "oci"] {
                let mut value = json!({"python@1": {"wasm": {"max_runtime": 100}, "oci": {"max_runtime": 200}}});
                value["python@1"][mode] = bad.clone();
                assert!(
                    serde_json::from_value::<JobProfiles>(value)
                        .map(|p| p.validate().is_err())
                        .unwrap_or(true)
                );
            }
        }
        let profiles: JobProfiles = serde_json::from_value(
            json!({"python@1": {"wasm": {"max_runtime": 100}, "oci": {"max_runtime": 200}}}),
        )
        .unwrap();
        profiles.validate().unwrap();
        assert_eq!(profiles.limit("python@1", false), Some(100));
        assert_eq!(profiles.limit("python@1", true), Some(200));
        assert_eq!(profiles.limit("unknown", false), None);
    }
}
