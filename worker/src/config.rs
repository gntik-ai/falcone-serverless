//! Versioned worker runtime configuration; parsing has no runtime side effects.

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfig {
    #[serde(default = "default_u32::<1>")]
    pub version: u32,
    #[serde(skip)]
    pub service_identity: Option<falcone_serverless_worker::server::identity::Config>,
    #[serde(skip)]
    pub job_profiles: falcone_serverless_worker::job::JobProfiles,
    /// Optional version 2/3 policy; absent allows all interactive profiles, empty denies all.
    #[serde(skip)]
    pub interactive_profiles: Option<Vec<String>>,
    /// The execute listener: serves only `POST /v1/execute`.
    #[serde(default = "default_u16::<8080>")]
    pub listen_port: u16,
    #[serde(default = "default_u16::<9090>")]
    pub metrics_port: u16,
    #[serde(default = "default_u16::<8081>")]
    pub probe_port: u16,
    #[serde(default = "startup_probe_path")]
    pub startup_probe_path: String,
    #[serde(default = "readiness_probe_path")]
    pub readiness_probe_path: String,
    pub pool_id: String,
    #[serde(default = "default_u32::<1>")]
    pub concurrency: u32,
    #[serde(default = "default_u64::<30000>")]
    pub default_wall_clock_ms: u64,
    #[serde(default = "default_u64::<300000>")]
    pub max_wall_clock_ms: u64,
    #[serde(default = "default_u64::<134217728>")]
    pub default_memory_bytes: u64,
    #[serde(default = "default_u64::<536870912>")]
    pub max_memory_bytes: u64,
    #[serde(default = "default_u64::<30000>")]
    pub drain_ms: u64,
    #[serde(default = "default_u64::<5000>")]
    pub cancel_reserve_ms: u64,
    #[serde(default = "default_u64::<10000>")]
    pub checkpoint_reserve_ms: u64,
    #[serde(default = "default_u64::<5000>")]
    pub kill_grace_ms: u64,
    #[serde(default = "cache_path")]
    pub cache_path: String,
    #[serde(default)]
    pub egress: EgressConfig,
    pub falcone_api_endpoint: String,
    pub falcone_dispatcher_endpoint: String,
    #[serde(default = "dispatcher_key_path")]
    pub dispatcher_key_path: String,
    /// The execution API's keys, present only in a `version = 2` file. Version 1 is a
    /// closed contract: it never accepts them, and a v1 file serves the defaults.
    #[serde(skip)]
    pub execute_api: Option<ExecuteApiConfig>,
}

/// The largest `ready_after_prepare_ms`: thirty minutes.
const MAX_READY_AFTER_PREPARE_MS: u64 = 1_800_000;

/// What version 2 adds to version 1 for the execution API.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ExecuteApiConfig {
    /// The control listener, a second pod-local port: serves only cancel and execution update.
    pub control_port: u16,
    /// Where the local platform finds artifacts: `<artifact_path>/<hex digest>.wasm`.
    pub artifact_path: String,
    /// Operator-owned public trust roots, separate from tenant artifact storage.
    pub artifact_trust_roots_path: String,
    /// Where the secrets a call names are fetched (`https`, or `http` to a cluster service);
    /// without it such a call is `SECRET_UNAVAILABLE`.
    pub secrets_endpoint: Option<String>,
    /// How long a prepared component whose source is gone is kept; 0 keeps it.
    pub cache_unused_after_ms: u64,
    /// The compiled code cache's size limit; 0 sets none.
    pub cache_max_bytes: u64,
    /// The longest readiness waits after a start for component preparation; 0 does not wait.
    pub ready_after_prepare_ms: u64,
    pub compile_threads: Option<usize>,
    pub memory_cache_count: u64,
    pub memory_cache_bytes: u64,
}

impl Default for ExecuteApiConfig {
    fn default() -> Self {
        Self {
            control_port: 8082,
            artifact_path: artifact_path(),
            artifact_trust_roots_path: artifact_trust_roots_path(),
            secrets_endpoint: None,
            cache_unused_after_ms: 3_600_000,
            cache_max_bytes: 0,
            ready_after_prepare_ms: 0,
            compile_threads: None,
            memory_cache_count: 16,
            memory_cache_bytes: 128 * 1024 * 1024,
        }
    }
}

impl RuntimeConfig {
    pub fn artifact_trust_roots_path(&self) -> String {
        self.execute_api
            .clone()
            .unwrap_or_default()
            .artifact_trust_roots_path
    }

    /// The `version = 2` key `secrets_endpoint`, parsed; `None` when absent.
    pub fn secrets_endpoint(&self) -> Option<falcone_serverless_worker::server::SecretsEndpoint> {
        let url = self.execute_api.as_ref()?.secrets_endpoint.as_deref()?;
        falcone_serverless_worker::server::SecretsEndpoint::parse(url)
    }

    /// The control listener's port: the `version = 2` key, or its default.
    pub fn control_port(&self) -> u16 {
        self.execute_api.clone().unwrap_or_default().control_port
    }

    /// The artifact directory: the `version = 2` key, or its default.
    pub fn artifact_path(&self) -> String {
        self.execute_api.clone().unwrap_or_default().artifact_path
    }

    /// The `version = 2` key `cache_unused_after_ms`, or its default; `None` when 0.
    pub fn cache_unused_after(&self) -> Option<std::time::Duration> {
        let ms = self
            .execute_api
            .clone()
            .unwrap_or_default()
            .cache_unused_after_ms;
        (ms != 0).then(|| std::time::Duration::from_millis(ms))
    }

    /// The versions 2 and 3 key `compile_threads`; defaults to the container CPU quota,
    /// rounded down and clamped to 1–4, or 1 when the quota is absent or unreadable.
    pub fn compile_threads(&self) -> usize {
        self.execute_api
            .as_ref()
            .and_then(|extension| extension.compile_threads)
            .unwrap_or_else(falcone_serverless_worker::compile_threads::container_threads)
    }

    /// The `version = 2` key `ready_after_prepare_ms`; zero when absent.
    pub fn ready_after_prepare(&self) -> std::time::Duration {
        let extension = self.execute_api.clone().unwrap_or_default();
        std::time::Duration::from_millis(extension.ready_after_prepare_ms)
    }

    /// The `version = 2` key `cache_max_bytes`; `None` when absent or 0.
    pub fn cache_max_bytes(&self) -> Option<u64> {
        let bytes = self.execute_api.clone().unwrap_or_default().cache_max_bytes;
        (bytes != 0).then_some(bytes)
    }

    pub fn memory_cache_limits(&self) -> (usize, u64) {
        let extension = self.execute_api.clone().unwrap_or_default();
        (
            usize::try_from(extension.memory_cache_count).unwrap_or(usize::MAX),
            extension.memory_cache_bytes,
        )
    }

    /// The effective configuration as JSON: version 2 adds its keys to the v1 fields.
    pub fn effective(&self) -> Result<serde_json::Value, String> {
        let mut value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        if let (Some(extension), Some(object)) = (&self.execute_api, value.as_object_mut()) {
            object.insert("compile_threads".into(), self.compile_threads().into());
            object.insert("control_port".into(), extension.control_port.into());
            object.insert(
                "artifact_trust_roots_path".into(),
                extension.artifact_trust_roots_path.clone().into(),
            );
            object.insert(
                "artifact_path".into(),
                extension.artifact_path.clone().into(),
            );
            object.insert(
                "cache_unused_after_ms".into(),
                extension.cache_unused_after_ms.into(),
            );
            object.insert("cache_max_bytes".into(), extension.cache_max_bytes.into());
            object.insert(
                "ready_after_prepare_ms".into(),
                extension.ready_after_prepare_ms.into(),
            );
            object.insert(
                "memory_cache_count".into(),
                extension.memory_cache_count.into(),
            );
            object.insert(
                "memory_cache_bytes".into(),
                extension.memory_cache_bytes.into(),
            );
            if let Some(endpoint) = &extension.secrets_endpoint {
                object.insert("secrets_endpoint".into(), endpoint.clone().into());
            }
        }
        if let Some(profiles) = &self.interactive_profiles {
            value["interactive_profiles"] =
                serde_json::to_value(profiles).map_err(|e| e.to_string())?;
        }
        if self.version == 3 {
            value["job_profiles"] =
                serde_json::to_value(&self.job_profiles).map_err(|e| e.to_string())?;
        }
        if let Some(identity) = &self.service_identity {
            value["service_identity"] =
                serde_json::to_value(identity).map_err(|e| e.to_string())?;
        }
        Ok(value)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EgressConfig {
    #[serde(default = "resolver_path")]
    pub resolver: String,
    #[serde(default)]
    pub allow_list: Vec<String>,
}

impl Default for EgressConfig {
    fn default() -> Self {
        Self {
            resolver: resolver_path(),
            allow_list: Vec::new(),
        }
    }
}

fn default_u16<const N: u16>() -> u16 {
    N
}
fn default_u32<const N: u32>() -> u32 {
    N
}
fn default_u64<const N: u64>() -> u64 {
    N
}
fn startup_probe_path() -> String {
    "/startupz".into()
}
fn readiness_probe_path() -> String {
    "/readyz".into()
}
fn cache_path() -> String {
    "/var/cache/falcone-worker".into()
}
fn artifact_path() -> String {
    "/var/run/falcone/artifacts".into()
}
fn dispatcher_key_path() -> String {
    "/var/run/falcone/dispatcher-keys".into()
}
fn resolver_path() -> String {
    "/etc/resolv.conf".into()
}

/// Parse only: no key/cache/resolver files are opened and no endpoints are contacted.
pub fn load_from_str(input: &str) -> Result<RuntimeConfig, String> {
    let parse = |error: toml::de::Error| error.message().to_owned();
    let mut table: toml::Table = toml::from_str(input).map_err(parse)?;
    // Version 2 adds execution API settings and artifact verification policy.
    // Version 1 stays closed: these keys are unknown like any other.
    let version = table
        .get("version")
        .and_then(toml::Value::as_integer)
        .unwrap_or(1);
    let identity = if matches!(version, 2 | 3) {
        table
            .remove("service_identity")
            .map(|value| {
                let identity: falcone_serverless_worker::server::identity::Config =
                    value.try_into().map_err(parse)?;
                identity.validate().map_err(str::to_owned)?;
                Ok::<_, String>(identity)
            })
            .transpose()?
    } else {
        None
    };
    let interactive_profiles = if matches!(version, 2 | 3) {
        table
            .remove("interactive_profiles")
            .map(|value| {
                let profiles: Vec<String> = value.try_into().map_err(parse)?;
                if profiles.iter().any(|profile| {
                    profile.split_once('@').is_none_or(|(name, version)| {
                        name.trim().is_empty() || version.trim().is_empty() || version.contains('@')
                    })
                }) {
                    return Err("interactive_profiles: expected name@version entries".to_owned());
                }
                Ok(profiles)
            })
            .transpose()?
    } else {
        None
    };
    let jobs = if version == 3 {
        let profiles: falcone_serverless_worker::job::JobProfiles = table
            .remove("job_profiles")
            .ok_or("job_profiles: required in version 3")?
            .try_into()
            .map_err(parse)?;
        profiles.validate()?;
        profiles
    } else {
        Default::default()
    };
    let extension = if matches!(version, 2 | 3) {
        let mut extension = ExecuteApiConfig::default();
        if let Some(value) = table.remove("control_port") {
            extension.control_port = value
                .as_integer()
                .and_then(|port| u16::try_from(port).ok())
                .ok_or("control_port: must be a port number")?;
        }
        if let Some(value) = table.remove("artifact_path") {
            extension.artifact_path = value
                .as_str()
                .ok_or("artifact_path: must be a string")?
                .to_owned();
        }
        if let Some(value) = table.remove("artifact_trust_roots_path") {
            extension.artifact_trust_roots_path = value
                .as_str()
                .ok_or("artifact_trust_roots_path: must be a string")?
                .to_owned();
        }
        if let Some(value) = table.remove("secrets_endpoint") {
            let url = value.as_str().ok_or("secrets_endpoint: must be a string")?;
            let endpoint = falcone_serverless_worker::server::SecretsEndpoint::parse(url).ok_or(
                "secrets_endpoint: must be an http or https URL without user, query or fragment",
            )?;
            if !endpoint.protects_credential() {
                return Err(
                    "secrets_endpoint: http is allowed only to a *.svc or *.svc.cluster.local host"
                        .into(),
                );
            }
            extension.secrets_endpoint = Some(url.to_owned());
        }
        if let Some(value) = table.remove("compile_threads") {
            extension.compile_threads = Some(
                value
                    .as_integer()
                    .and_then(|number| usize::try_from(number).ok())
                    .filter(|number| (1..=8).contains(number))
                    .ok_or("compile_threads: must be an integer from 1 to 8")?,
            );
        }
        if let Some(value) = table.remove("ready_after_prepare_ms") {
            extension.ready_after_prepare_ms = value
                .as_integer()
                .and_then(|number| u64::try_from(number).ok())
                .filter(|number| *number <= MAX_READY_AFTER_PREPARE_MS)
                .ok_or_else(|| {
                    format!(
                        "ready_after_prepare_ms: must be an integer from 0 to \
                         {MAX_READY_AFTER_PREPARE_MS}"
                    )
                })?;
        }
        for (field, target) in [
            (
                "cache_unused_after_ms",
                &mut extension.cache_unused_after_ms,
            ),
            ("cache_max_bytes", &mut extension.cache_max_bytes),
            ("memory_cache_count", &mut extension.memory_cache_count),
            ("memory_cache_bytes", &mut extension.memory_cache_bytes),
        ] {
            if let Some(value) = table.remove(field) {
                *target = value
                    .as_integer()
                    .and_then(|number| u64::try_from(number).ok())
                    .ok_or_else(|| format!("{field}: must be a non-negative integer"))?;
            }
        }
        table.insert("version".into(), toml::Value::Integer(1));
        Some(extension)
    } else {
        None
    };
    let mut config: RuntimeConfig = table.try_into().map_err(parse)?;
    config.service_identity = identity;
    config.interactive_profiles = interactive_profiles;
    if let Some(extension) = extension {
        config.version = version as u32;
        config.job_profiles = jobs;
        config.execute_api = Some(extension);
    } else if config.version != 1 {
        return Err("version: only v1, v2 and v3 (version = 1, 2 or 3) are supported".into());
    }
    for (field, value) in [
        ("pool_id", &config.pool_id),
        ("falcone_api_endpoint", &config.falcone_api_endpoint),
        (
            "falcone_dispatcher_endpoint",
            &config.falcone_dispatcher_endpoint,
        ),
    ] {
        if value.trim().is_empty() {
            return Err(format!("{field}: must not be empty"));
        }
    }
    if config.artifact_trust_roots_path().trim().is_empty() {
        return Err("artifact_trust_roots_path: must not be empty".into());
    }
    if config.artifact_path().trim().is_empty() {
        return Err("artifact_path: must not be empty".into());
    }
    if config.concurrency == 0 {
        return Err("concurrency: must be at least 1".into());
    }
    if config.listen_port == config.control_port() {
        return Err("control_port: must differ from listen_port".into());
    }
    if config.default_wall_clock_ms > config.max_wall_clock_ms {
        return Err("default_wall_clock_ms must not exceed max_wall_clock_ms".into());
    }
    if config.default_memory_bytes > config.max_memory_bytes {
        return Err("default_memory_bytes must not exceed max_memory_bytes".into());
    }
    let reserves = config
        .cancel_reserve_ms
        .checked_add(config.checkpoint_reserve_ms)
        .and_then(|total| total.checked_add(config.kill_grace_ms));
    if reserves.is_none_or(|total| total > config.drain_ms) {
        return Err(
            "cancel_reserve_ms + checkpoint_reserve_ms + kill_grace_ms must fit in drain_ms".into(),
        );
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    #[test]
    fn ready_after_prepare_is_bounded_effective_and_documented() {
        let base = "version = 2\npool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'\n";
        for (line, wanted) in [
            ("", 0),
            ("ready_after_prepare_ms = 0", 0),
            ("ready_after_prepare_ms = 480000", 480_000),
            ("ready_after_prepare_ms = 1800000", 1_800_000),
        ] {
            let config = super::load_from_str(&format!("{base}{line}")).unwrap();
            assert_eq!(config.ready_after_prepare().as_millis(), wanted);
            assert_eq!(
                config.effective().unwrap()["ready_after_prepare_ms"],
                wanted as u64
            );
        }
        for value in ["-1", "1800001", "'480000'", "1.5", "true", "[]"] {
            let error = super::load_from_str(&format!("{base}ready_after_prepare_ms = {value}"))
                .unwrap_err();
            assert_eq!(
                error, "ready_after_prepare_ms: must be an integer from 0 to 1800000",
                "{value}"
            );
        }
        let v1 = base.replace("version = 2", "version = 1");
        let error = super::load_from_str(&format!("{v1}ready_after_prepare_ms = 1")).unwrap_err();
        assert!(error.contains("ready_after_prepare_ms"), "{error}");
        assert!(DOC.contains("| ready_after_prepare_ms | ms | 0 |"));
    }

    #[test]
    fn interactive_profiles_are_optional_closed_and_documented() {
        let base = "version = 2\npool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'\n";
        assert!(
            super::load_from_str(base)
                .unwrap()
                .interactive_profiles
                .is_none()
        );
        for list in ["[]", "['python@1']"] {
            let config =
                super::load_from_str(&format!("{base}interactive_profiles = {list}")).unwrap();
            assert_eq!(
                config.interactive_profiles.as_ref().unwrap().len(),
                if list == "[]" { 0 } else { 1 }
            );
            assert_eq!(
                config.effective().unwrap()["interactive_profiles"],
                serde_json::to_value(config.interactive_profiles.unwrap()).unwrap()
            );
        }
        for list in ["['python']", "['@1']", "['python@']", "[1]", "true"] {
            assert!(super::load_from_str(&format!("{base}interactive_profiles = {list}")).is_err());
        }
        assert!(
            super::load_from_str(&format!(
                "{}interactive_profiles = []",
                base.replace("version = 2", "version = 1")
            ))
            .is_err()
        );
        for text in [
            "`interactive_profiles`",
            "`name@version`",
            "`GET /livez`",
            "`server::identity::Verifier::ready`",
            "`server::platform::LocalPlatform::ready`",
        ] {
            assert!(DOC.contains(text), "missing contract: {text}");
        }
    }

    const DOC: &str = include_str!("../../docs/contracts/worker-runtime-config.md");
    const FIELDS: [[&str; 5]; 22] = [
        ["version", "u32", "none", "1", "false"],
        ["listen_port", "u16", "port", "8080", "false"],
        ["metrics_port", "u16", "port", "9090", "false"],
        ["probe_port", "u16", "port", "8081", "false"],
        ["startup_probe_path", "string", "path", "/startupz", "false"],
        ["readiness_probe_path", "string", "path", "/readyz", "false"],
        ["pool_id", "string", "none", "none", "true"],
        ["concurrency", "u32", "invocations/replica", "1", "false"],
        ["default_wall_clock_ms", "u64", "ms", "30000", "false"],
        ["max_wall_clock_ms", "u64", "ms", "300000", "false"],
        ["default_memory_bytes", "u64", "bytes", "134217728", "false"],
        ["max_memory_bytes", "u64", "bytes", "536870912", "false"],
        ["drain_ms", "u64", "ms", "30000", "false"],
        ["cancel_reserve_ms", "u64", "ms", "5000", "false"],
        ["checkpoint_reserve_ms", "u64", "ms", "10000", "false"],
        ["kill_grace_ms", "u64", "ms", "5000", "false"],
        [
            "cache_path",
            "string",
            "path",
            "/var/cache/falcone-worker",
            "false",
        ],
        [
            "egress.resolver",
            "string",
            "path",
            "/etc/resolv.conf",
            "false",
        ],
        [
            "egress.allow_list",
            "array<string>",
            "URL origin",
            "[]",
            "false",
        ],
        ["falcone_api_endpoint", "string", "URL", "none", "true"],
        [
            "falcone_dispatcher_endpoint",
            "string",
            "URL",
            "none",
            "true",
        ],
        [
            "dispatcher_key_path",
            "string",
            "path",
            "/var/run/falcone/dispatcher-keys",
            "false",
        ],
    ];
    const POSTURE: [[&str; 2]; 7] = [
        ["readOnlyRootFilesystem", "true"],
        ["runAsNonRoot", "true"],
        ["allowPrivilegeEscalation", "false"],
        ["capabilities.drop", "ALL"],
        ["seccompProfile", "RuntimeDefault"],
        ["automountServiceAccountToken", "false"],
        ["standingFalconeCredential", "none"],
    ];

    fn section<'a>(doc: &'a str, heading: &str) -> Result<&'a str, String> {
        let marker = format!("## {heading}\n");
        let (_, body) = doc
            .split_once(&marker)
            .ok_or_else(|| format!("missing {heading}"))?;
        Ok(body.split("\n## ").next().unwrap_or(body))
    }

    fn table<'a>(
        text: &'a str,
        header: &[&str],
    ) -> Result<BTreeMap<&'a str, Vec<&'a str>>, String> {
        let mut lines = text.lines().filter(|line| line.starts_with('|'));
        let cells = |line: &'a str| -> Vec<&'a str> {
            line.trim_matches('|').split('|').map(str::trim).collect()
        };
        if lines.next().map(cells).as_deref() != Some(header) {
            return Err(format!("missing table header {header:?}"));
        }
        let separator = lines.next().map(cells).ok_or("missing table separator")?;
        if separator.len() != header.len() || separator.iter().any(|cell| *cell != "---") {
            return Err("invalid table separator".into());
        }
        let mut rows = BTreeMap::new();
        for line in lines {
            let row = cells(line);
            if row.len() != header.len() || row[0].is_empty() {
                return Err(format!("invalid table row: {line}"));
            }
            if rows.insert(row[0], row).is_some() {
                return Err(format!("duplicate table row: {line}"));
            }
        }
        Ok(rows)
    }

    fn check_rows<const N: usize>(
        rows: BTreeMap<&str, Vec<&str>>,
        expected: &[[&str; N]],
    ) -> Result<(), String> {
        for row in expected {
            if rows.get(row[0]).map(Vec::as_slice) != Some(row.as_slice()) {
                return Err(format!("{}: missing or changed v1 row", row[0]));
            }
        }
        if rows.len() != expected.len() {
            return Err("unexpected v1 row".into());
        }
        Ok(())
    }

    fn check_contract(doc: &str) -> Result<(), String> {
        if !doc.lines().any(|line| line == "Contract version: v1") {
            return Err("missing Contract version: v1".into());
        }
        check_rows(
            table(
                section(doc, "Fields")?,
                &["name", "type", "unit", "default", "required"],
            )?,
            &FIELDS,
        )?;
        check_rows(
            table(
                section(doc, "Restricted pod posture")?,
                &["requirement", "required value"],
            )?,
            &POSTURE,
        )
    }

    fn row(doc: &str, name: &str) -> String {
        doc.lines()
            .find(|line| line.starts_with(&format!("| {name} |")))
            .expect("fixture row")
            .to_owned()
    }

    fn canonical_toml(doc: &str) -> Result<&str, String> {
        if doc.matches("```toml\n").count() != 1 || doc.matches("```").count() != 2 {
            return Err("expected exactly one fenced TOML example".into());
        }
        doc.split_once("```toml\n")
            .and_then(|(_, body)| body.split_once("\n```"))
            .map(|(toml, _)| toml)
            .ok_or_else(|| "missing closing TOML fence".into())
    }

    fn assert_documented_values(config: &super::RuntimeConfig) {
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            serde_json::json!({
                "version": 1,
                "listen_port": 8080,
                "metrics_port": 9090,
                "probe_port": 8081,
                "startup_probe_path": "/startupz",
                "readiness_probe_path": "/readyz",
                "pool_id": "tenant-a-interactive",
                "concurrency": 1,
                "default_wall_clock_ms": 30000,
                "max_wall_clock_ms": 300000,
                "default_memory_bytes": 134217728,
                "max_memory_bytes": 536870912,
                "drain_ms": 30000,
                "cancel_reserve_ms": 5000,
                "checkpoint_reserve_ms": 10000,
                "kill_grace_ms": 5000,
                "cache_path": "/var/cache/falcone-worker",
                "egress": { "resolver": "/etc/resolv.conf", "allow_list": [] },
                "falcone_api_endpoint": "https://falcone.example.test/api",
                "falcone_dispatcher_endpoint": "https://dispatcher.example.test",
                "dispatcher_key_path": "/var/run/falcone/dispatcher-keys"
            })
        );
    }

    const MINIMAL: &str = r#"
        pool_id = "tenant-a-interactive"
        falcone_api_endpoint = "https://falcone.example.test/api"
        falcone_dispatcher_endpoint = "https://dispatcher.example.test"
    "#;

    #[test]
    fn rejects_missing_or_blank_identity_and_endpoints() {
        for field in [
            "pool_id",
            "falcone_api_endpoint",
            "falcone_dispatcher_endpoint",
        ] {
            let line = MINIMAL
                .lines()
                .find(|line| line.trim().starts_with(field))
                .unwrap();
            for replacement in [String::new(), format!("{field} = \"   \"")] {
                let fixture = MINIMAL.replace(line, &replacement);
                let error = super::load_from_str(&fixture).unwrap_err();
                assert!(error.contains(field), "{error}");
            }
        }
    }

    #[test]
    fn rejects_unknown_keys_credential_values_and_destination_check_switches() {
        for key in [
            "unknown",
            "dispatcher_token",
            "block_private",
            "block_link_local",
            "block_metadata",
            "redirect_rechecks",
            "dns_pinning",
        ] {
            for table in ["", "[egress]\n"] {
                let fixture = format!("{MINIMAL}\n{table}{key} = false");
                let error = super::load_from_str(&fixture).unwrap_err();
                assert!(error.contains(key), "{error}");
            }
        }
        let error =
            super::load_from_str(&format!("dispatcher_token = \"fixture-token\"\n{MINIMAL}"))
                .unwrap_err();
        assert!(error.contains("dispatcher_token"));
        assert!(!error.contains("fixture-token"));
    }

    #[test]
    fn default_budgets_must_not_exceed_their_maximums() {
        for (default, maximum, limit) in [
            ("default_wall_clock_ms", "max_wall_clock_ms", 30000),
            ("default_memory_bytes", "max_memory_bytes", 134217728),
        ] {
            let equal = format!("{MINIMAL}\n{maximum} = {limit}");
            super::load_from_str(&equal).expect("default equal to maximum");
            for fixture in [
                format!("{MINIMAL}\n{maximum} = {}", limit - 1),
                format!("{equal}\n{default} = {}", limit + 1),
            ] {
                let error = super::load_from_str(&fixture).unwrap_err();
                assert!(
                    error.contains(default) && error.contains(maximum),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn drain_reserves_and_kill_grace_must_fit_without_overflow() {
        super::load_from_str(&format!("{MINIMAL}\ndrain_ms = 20000")).expect("equal drain budget");
        for budgets in [
            "drain_ms = 19999",
            "cancel_reserve_ms = 20000",
            "checkpoint_reserve_ms = 20001",
            "kill_grace_ms = 15001",
            "cancel_reserve_ms = 9223372036854775807\ncheckpoint_reserve_ms = 9223372036854775807\nkill_grace_ms = 2",
        ] {
            let error = super::load_from_str(&format!("{MINIMAL}\n{budgets}")).unwrap_err();
            assert!(error.contains("drain_ms"), "{error}");
        }
    }

    #[test]
    fn rejects_unsupported_version() {
        let error = super::load_from_str(&format!("version = 4\n{MINIMAL}")).unwrap_err();
        assert!(error.contains("version"), "{error}");
    }

    #[test]
    fn version_one_stays_closed_to_the_execution_api_keys() {
        for key in ["control_port = 8083", "artifact_path = \"/artifacts\""] {
            for prefix in ["", "version = 1\n"] {
                let error = super::load_from_str(&format!("{prefix}{key}\n{MINIMAL}")).unwrap_err();
                assert!(error.contains(key.split(' ').next().unwrap()), "{error}");
            }
        }
        // A v1 file serves the execution API's defaults and prints only v1 fields.
        let config = super::load_from_str(MINIMAL).unwrap();
        assert_eq!(
            (config.control_port(), config.artifact_path().as_str()),
            (8082, "/var/run/falcone/artifacts")
        );
        let effective = config.effective().unwrap();
        assert!(
            effective.get("control_port").is_none() && effective.get("artifact_path").is_none()
        );
    }

    #[test]
    fn version_two_adds_the_control_port_and_artifact_path() {
        let config = super::load_from_str(&format!(
            "version = 2\ncontrol_port = 8083\nartifact_path = \"/artifacts\"\n{MINIMAL}"
        ))
        .expect("v2 config");
        assert_eq!(config.version, 2);
        assert_eq!(
            (config.control_port(), config.artifact_path().as_str()),
            (8083, "/artifacts")
        );
        let effective = config.effective().unwrap();
        assert_eq!(effective["version"], 2);
        assert_eq!(effective["control_port"], 8083);
        assert_eq!(effective["artifact_path"], "/artifacts");
        // Omitted keys take their defaults; the v1 fields are still closed.
        let config = super::load_from_str(&format!("version = 2\n{MINIMAL}")).unwrap();
        assert_eq!(config.control_port(), 8082);
        for bad in [
            "unknown = 1",
            "control_port = 70000",
            "control_port = \"x\"",
            "control_port = 8080",
            "artifact_path = \" \"",
        ] {
            assert!(
                super::load_from_str(&format!("version = 2\n{bad}\n{MINIMAL}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn minimal_config_defaults_every_optional_field() {
        let config = super::load_from_str(MINIMAL).expect("minimal config");
        assert_documented_values(&config);
    }

    #[test]
    fn canonical_example_loads_with_documented_values() {
        let config = super::load_from_str(canonical_toml(DOC).unwrap()).expect("canonical config");
        assert_documented_values(&config);
    }

    pub(super) struct TempConfig(pub(super) std::path::PathBuf);

    impl TempConfig {
        pub(super) fn new(text: &str) -> Self {
            use std::io::Write;
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "falcone-config-{}-{}.toml",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = std::fs::File::create_new(&path).expect("create temporary config");
            let fixture = Self(path);
            file.write_all(text.as_bytes())
                .expect("write temporary config");
            fixture
        }

        fn args(&self) -> [std::ffi::OsString; 2] {
            ["--check-config".into(), self.0.as_os_str().to_owned()]
        }
    }

    impl Drop for TempConfig {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).expect("remove temporary config");
        }
    }

    #[test]
    fn check_config_returns_success_and_prints_effective_config() {
        let fixture = TempConfig::new(canonical_toml(DOC).unwrap());
        assert_eq!(crate::run(&fixture.args()), 0);
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        assert_eq!(
            crate::run_with_io(&fixture.args(), &mut stdout, &mut stderr),
            0
        );
        assert!(stderr.is_empty());
        let printed: super::RuntimeConfig =
            serde_json::from_slice(&stdout).expect("effective JSON");
        assert_documented_values(&printed);
    }

    #[test]
    fn check_config_returns_failure_with_errors_on_stderr() {
        let fixture = TempConfig::new(&format!("unknown = true\n{}", canonical_toml(DOC).unwrap()));
        let mut missing = fixture.args();
        missing[1] = fixture.0.with_extension("missing").into_os_string();
        for (args, expected) in [(fixture.args(), "unknown"), (missing, "read config")] {
            assert_ne!(crate::run(&args), 0);
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            assert_ne!(crate::run_with_io(&args, &mut stdout, &mut stderr), 0);
            assert!(stdout.is_empty());
            let error = String::from_utf8(stderr).unwrap();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn check_config_requires_exactly_one_path() {
        for args in [
            vec!["--check-config".into()],
            vec!["--check-config".into(), "a".into(), "b".into()],
        ] {
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            assert_ne!(crate::run_with_io(&args, &mut stdout, &mut stderr), 0);
            assert!(stdout.is_empty());
            assert!(
                String::from_utf8(stderr)
                    .unwrap()
                    .contains("--check-config PATH")
            );
        }
    }

    #[test]
    fn committed_document_matches_v1() {
        check_contract(DOC).expect("v1 runtime contract");
    }

    #[test]
    fn checker_rejects_missing_or_changed_version() {
        for version in ["", "Contract version: v2"] {
            assert!(
                check_contract(&DOC.replace("Contract version: v1", version))
                    .unwrap_err()
                    .contains("v1")
            );
        }
    }

    #[test]
    fn checker_names_each_missing_field_and_each_changed_cell() {
        for field in FIELDS {
            let original = row(DOC, field[0]);
            assert!(
                check_contract(&DOC.replace(&original, ""))
                    .unwrap_err()
                    .contains(field[0])
            );
            for column in 1..5 {
                let mut changed = field;
                changed[column] = "wrong";
                let changed = format!("| {} |", changed.join(" | "));
                assert!(
                    check_contract(&DOC.replace(&original, &changed))
                        .unwrap_err()
                        .contains(field[0])
                );
            }
        }
    }

    #[test]
    fn checker_names_each_missing_or_changed_posture() {
        for posture in POSTURE {
            let original = row(DOC, posture[0]);
            assert!(
                check_contract(&DOC.replace(&original, ""))
                    .unwrap_err()
                    .contains(posture[0])
            );
            let changed = format!(
                "| {} | {} |",
                posture[0],
                if posture[1] == "false" {
                    "true"
                } else {
                    "wrong"
                }
            );
            assert!(
                check_contract(&DOC.replace(&original, &changed))
                    .unwrap_err()
                    .contains(posture[0])
            );
        }
    }
}

#[cfg(test)]
mod job_config_tests {
    #[test]
    fn version_three_requires_bounded_profiles_for_both_modes() {
        let base = "version = 3\npool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'\n";
        assert!(super::load_from_str(base).is_err());
        for value in ["0", "2592000001", "'unbounded'"] {
            let text = format!(
                "{base}[job_profiles.'python@1'.wasm]\nmax_runtime = {value}\n[job_profiles.'python@1'.oci]\nmax_runtime = 200"
            );
            assert!(super::load_from_str(&text).is_err());
        }
        let valid = format!(
            "{base}[job_profiles.'python@1'.wasm]\nmax_runtime = 100\n[job_profiles.'python@1'.oci]\nmax_runtime = 200"
        );
        let config = super::load_from_str(&valid).unwrap();
        assert_eq!(
            config.effective().unwrap()["job_profiles"]["python@1"]["oci"]["max_runtime"],
            200
        );
        assert!(super::load_from_str(&valid.replace("max_runtime = 200", "")).is_err());
    }
}

fn artifact_trust_roots_path() -> String {
    "/etc/falcone/artifact-trust-roots".into()
}

#[cfg(test)]
mod cache_removal_config_tests {
    use std::time::Duration;

    const MINIMAL: &str = "pool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'\n";

    #[test]
    fn memory_retention_limits_are_versioned_and_zero_disables_retention() {
        let config = super::load_from_str(&format!(
            "version = 2\nmemory_cache_count = 0\nmemory_cache_bytes = 1048576\n{MINIMAL}"
        ))
        .unwrap();
        assert_eq!(config.memory_cache_limits(), (0, 1048576));
        let effective = config.effective().unwrap();
        assert_eq!(effective["memory_cache_count"], 0);
        assert_eq!(effective["memory_cache_bytes"], 1048576);
    }

    #[test]
    fn removal_defaults_to_one_hour_without_a_size_limit_and_can_be_switched_off() {
        for version in [1, 2] {
            let config = super::load_from_str(&format!("version = {version}\n{MINIMAL}")).unwrap();
            assert_eq!(config.cache_unused_after(), Some(Duration::from_secs(3600)));
            assert_eq!(config.cache_max_bytes(), None);
            assert_eq!(config.memory_cache_limits(), (16, 128 * 1024 * 1024));
        }
        let config = super::load_from_str(&format!(
            "version = 2\ncache_unused_after_ms = 0\ncache_max_bytes = 1024\n{MINIMAL}"
        ))
        .unwrap();
        assert_eq!(
            (config.cache_unused_after(), config.cache_max_bytes()),
            (None, Some(1024))
        );
        let effective = config.effective().unwrap();
        assert_eq!(effective["cache_unused_after_ms"], 0);
        assert_eq!(effective["cache_max_bytes"], 1024);
        for key in [
            "cache_unused_after_ms",
            "cache_max_bytes",
            "memory_cache_count",
            "memory_cache_bytes",
        ] {
            for bad in [format!("{key} = -1"), format!("{key} = 'x'")] {
                let text = format!("version = 2\n{bad}\n{MINIMAL}");
                assert!(super::load_from_str(&text).unwrap_err().contains(key));
            }
            assert!(super::load_from_str(&format!("{key} = 1\n{MINIMAL}")).is_err());
        }
    }
}

#[cfg(test)]
mod artifact_trust_config_tests {
    #[test]
    fn the_secrets_endpoint_is_optional_versioned_and_validated() {
        let minimal =
            "pool_id = \"p\"\nfalcone_api_endpoint = \"a\"\nfalcone_dispatcher_endpoint = \"d\"";
        let parse = |line: &str, version: u32| {
            super::load_from_str(&format!("version = {version}\n{line}\n{minimal}"))
        };
        let absent = parse("", 2).unwrap();
        assert!(absent.secrets_endpoint().is_none());
        assert!(
            absent
                .effective()
                .unwrap()
                .get("secrets_endpoint")
                .is_none()
        );
        let set = parse("secrets_endpoint = \"http://falcone.svc:8080/grant\"", 2).unwrap();
        assert!(set.secrets_endpoint().is_some());
        assert_eq!(
            set.effective().unwrap()["secrets_endpoint"],
            "http://falcone.svc:8080/grant"
        );
        assert!(parse("secrets_endpoint = \"falcone.svc\"", 2).is_err());
        assert!(parse("secrets_endpoint = \"https://falcone.example/g\"", 2).is_ok());
        for clear in ["http://falcone.example/g", "http://127.0.0.1:8080/g"] {
            let error = parse(&format!("secrets_endpoint = \"{clear}\""), 2).unwrap_err();
            assert!(error.contains("*.svc"), "{error}");
        }
        assert!(parse("secrets_endpoint = 1", 2).is_err());
        assert!(parse("secrets_endpoint = \"http://falcone.svc\"", 1).is_err());
    }

    #[test]
    fn trust_roots_are_versioned_and_never_accepted_as_blank() {
        let minimal = "pool_id = \"pool-test\"\nfalcone_api_endpoint = \"https://api.invalid\"\nfalcone_dispatcher_endpoint = \"https://dispatcher.invalid\"";
        assert!(
            super::load_from_str(&format!(
                "version = 1\nartifact_trust_roots_path = \"/trust\"\n{minimal}"
            ))
            .is_err()
        );
        let config = super::load_from_str(&format!(
            "version = 2\nartifact_trust_roots_path = \"/trust\"\n{minimal}"
        ))
        .unwrap();
        assert_eq!(config.artifact_trust_roots_path(), "/trust");
        assert_eq!(
            config.effective().unwrap()["artifact_trust_roots_path"],
            "/trust"
        );
        assert!(
            super::load_from_str(&format!(
                "version = 2\nartifact_trust_roots_path = \" \"\n{minimal}"
            ))
            .is_err()
        );
    }
}

#[cfg(test)]
mod identity_config_tests {
    const DOC: &str =
        include_str!("../../docs/contracts/worker-execution-api/dispatcher-identity.md");
    fn config() -> String {
        let identity = DOC
            .split_once("```toml\n")
            .unwrap()
            .1
            .split_once("\n```")
            .unwrap()
            .0;
        format!(
            "version = 2\npool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'\n{identity}"
        )
    }

    #[test]
    fn identity_policy_is_explicit_closed_and_preserved_in_effective_config() {
        let text = config();
        let config = super::load_from_str(&text).unwrap();
        assert_eq!(
            config.effective().unwrap()["service_identity"]["namespace"],
            "configured-execution-namespace"
        );
        for switch in [
            "enabled",
            "disabled",
            "skip_verification",
            "allow_unsigned",
            "test_mode",
        ] {
            let bad = text.replace(
                "[service_identity]\n",
                &format!("[service_identity]\n{switch} = false\n"),
            );
            assert!(super::load_from_str(&bad).is_err());
        }
        assert!(super::load_from_str(&text.replace("version = 2", "version = 1")).is_err());
    }

    #[test]
    fn identity_policy_rejects_missing_ambiguous_or_unbound_trust() {
        for (from, to) in [
            (
                "execution_namespaces = [\"configured-execution-namespace\"]",
                "execution_namespaces = []",
            ),
            (
                "namespace = \"configured-execution-namespace\"",
                "namespace = \"other-namespace\"",
            ),
            ("configured-shim-audience", "configured-worker-audience"),
            ("configured-dispatcher-client", "*"),
            ("configured-tenant", ""),
            (
                "https://identity.example.invalid/realms/configured-realm/protocol/openid-connect/certs",
                "http://identity.example.invalid/certs",
            ),
            (
                "ca_certificate_path = \"/etc/falcone/identity-ca.der\"",
                "ca_certificate_path = \"\"",
            ),
        ] {
            assert!(
                super::load_from_str(&config().replace(from, to)).is_err(),
                "{from}"
            );
        }
    }

    #[test]
    fn serving_without_policy_never_opens_listeners() {
        let text = "version = 2\npool_id = 'pool'\nfalcone_api_endpoint = 'https://api.invalid'\nfalcone_dispatcher_endpoint = 'https://dispatcher.invalid'";
        let fixture = super::tests::TempConfig::new(text);
        let args = ["serve".into(), fixture.0.as_os_str().to_owned()];
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        assert_ne!(crate::run_with_io(&args, &mut output, &mut errors), 0);
        assert_eq!(
            String::from_utf8(errors).unwrap().trim(),
            "service_identity: required to serve"
        );
    }
}

#[cfg(test)]
mod compile_thread_tests {
    const BASE: &str =
        "pool_id = 'pool'\nfalcone_api_endpoint = 'a'\nfalcone_dispatcher_endpoint = 'd'\n";

    #[test]
    fn compile_threads_are_closed_bounded_and_effective_in_v2_and_v3() {
        for version in [2, 3] {
            let profiles = if version == 3 {
                "[job_profiles.'python@1'.wasm]\nmax_runtime = 100\n[job_profiles.'python@1'.oci]\nmax_runtime = 100\n"
            } else {
                ""
            };
            for threads in [1, 2, 4, 8] {
                let config = super::load_from_str(&format!(
                    "version = {version}\n{BASE}compile_threads = {threads}\n{profiles}"
                ))
                .unwrap();
                assert_eq!(config.compile_threads(), threads);
                assert_eq!(config.effective().unwrap()["compile_threads"], threads);
            }
            for value in ["0", "9", "-1", "1.5", "'2'", "true"] {
                let error = super::load_from_str(&format!(
                    "version = {version}\n{BASE}compile_threads = {value}\n{profiles}"
                ))
                .unwrap_err();
                assert_eq!(error, "compile_threads: must be an integer from 1 to 8");
            }
        }
        assert!(
            super::load_from_str(&format!("{BASE}compile_threads = 1"))
                .unwrap_err()
                .contains("compile_threads")
        );
    }
}
