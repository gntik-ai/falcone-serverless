//! The host binding layer: where the execution credential lives.
//!
//! The credential is bound here and nowhere else. A guest never receives it: the guest
//! sees only the invocation context and the capability interfaces the host links, and the
//! capability host reaches the platform through [`Bindings`], which a [`Platform`] builds per
//! execution and which alone retains the credential.

use crate::host::secrets::wipe;
use crate::host::{Bindings, Context, HostError, Level, Operation, Reply};
use std::fmt;
use std::sync::{Arc, Mutex};

/// The execution credential's claims. It prints as a marker and is read only by the
/// platform that binds it.
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The claims, for the binding layer only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Why the platform could not supply something.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unavailable {
    NotFound,
    Failed,
}

/// What the component directory holds for a digest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Component {
    /// Not there, or not completely there yet.
    Missing,
    Present,
    /// There, with provenance that can never authenticate it.
    Invalid,
}

/// The system boundary of the worker: where artifacts come from and how the credential is
/// bound to capabilities. Both calls may block; the server supervises them under the
/// execution's deadline and leaves them at `until` or on cancel.
pub trait Platform: Send + Sync + 'static {
    /// Untrusted (revision, digest) candidates; preparation authenticates each before use.
    fn preparation_candidates(
        &self,
        handled: &std::collections::HashSet<String>,
    ) -> Vec<(String, String)> {
        let _ = handled;
        Vec::new()
    }

    /// The component's presence, for the status request. Must not block or read the artifact.
    fn component(&self, _: &str) -> Component {
        Component::Missing
    }

    /// True only when the component is certainly no longer in the component directory, which
    /// lets the worker remove what it prepared from it. Missing support keeps everything.
    fn component_left(&self, _: &str) -> bool {
        false
    }

    /// Change marker for preparation inputs; absent markers use capped retry polling.
    fn preparation_stamp(&self, _: &str) -> Option<String> {
        None
    }

    /// No generic store health protocol exists. Implementations without a check fail closed.
    fn ready(&self) -> bool {
        false
    }

    /// Audits execute-message parsing and protocol admission rejections without retaining untrusted input or credential claims.
    fn rejected(&self, refusal: &crate::api::Refusal) {
        eprintln!(
            "{}",
            serde_json::json!({"event": "execution_rejected.v1", "refusal": refusal})
        );
    }

    /// Emits one structured usage fact per admitted attempt. No charging policy lives here.
    fn usage(&self, fact: &super::usage::AttemptUsage) {
        eprintln!(
            "{}",
            serde_json::to_string(fact).expect("usage fact is serializable")
        );
    }

    /// The artifact bytes of the revision, by digest (`sha256:<hex>`). The server verifies
    /// the digest of what it gets.
    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable>;

    /// Verify detached provenance against operator-configured roots. Missing support fails closed.
    fn verify_artifact(&self, _: &str, _: &str, _: &[u8]) -> bool {
        false
    }

    /// Records a signature refusal without retaining artifact, provenance or signature bytes.
    fn artifact_rejected(&self, revision: &str, digest: &str) {
        eprintln!(
            "{}",
            serde_json::json!({
                "event": "artifact_signature_rejected.v1", "revision": revision,
                "artifact_digest": digest, "code": "artifact_signature_invalid"
            })
        );
    }

    /// Binds the credential for one execution and returns the bindings for the capability
    /// host. Log operations never reach them: the server captures and redacts logs.
    fn bind(&self, context: &Context, credential: Secret)
    -> Result<Arc<dyn Bindings>, Unavailable>;
}

/// The worker's own platform until the dispatcher adopts the execution API: artifacts come
/// from a pod-local directory (`<dir>/<hex digest>.wasm`), and every capability is denied.
/// The credential is held by the bindings and used for nothing.
pub struct LocalPlatform {
    directory: std::path::PathBuf,
    trust_roots: std::path::PathBuf,
}

impl LocalPlatform {
    pub fn with_trust_roots(mut self, directory: impl Into<std::path::PathBuf>) -> Self {
        self.trust_roots = directory.into();
        self
    }

    pub fn new(directory: impl Into<std::path::PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            trust_roots: "/etc/falcone/artifact-trust-roots".into(),
        }
    }
}

/// Local bindings retain the credential, serve gated HTTPS, and deny other capabilities.
struct Denied {
    _credential: Secret,
}

impl Bindings for Denied {
    fn resolve(&self, host: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
        crate::host::https::resolve(host)
    }
    fn http(
        &self,
        _: &Context,
        request: &crate::host::net::PinnedRequest,
    ) -> Result<crate::host::net::Response, HostError> {
        crate::host::https::request(request)
    }

    fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
        Err(HostError::Denied)
    }
}

fn bounded_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(crate::artifact_signature::MAX_EVIDENCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > crate::artifact_signature::MAX_EVIDENCE_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

impl Platform for LocalPlatform {
    fn component(&self, digest: &str) -> Component {
        let Some(hex) = digest.strip_prefix("sha256:") else {
            return Component::Missing;
        };
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Component::Missing;
        }
        let signature = self.directory.join(format!("{hex}.signature.json"));
        if !signature.is_file() || !self.directory.join(format!("{hex}.wasm")).is_file() {
            return Component::Missing;
        }
        // The same evidence the preparation scan accepts as a candidate.
        match bounded_json::<crate::artifact_signature::Evidence>(&signature) {
            Some(evidence)
                if evidence.provenance.artifact_digest == digest
                    && crate::artifact_signature::key_id_valid(&evidence.key_id) =>
            {
                Component::Present
            }
            _ => Component::Invalid,
        }
    }

    fn component_left(&self, digest: &str) -> bool {
        let Some(hex) = digest.strip_prefix("sha256:") else {
            return false;
        };
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        // A directory that is itself unavailable says nothing about its components.
        self.directory.is_dir()
            && std::fs::symlink_metadata(self.directory.join(format!("{hex}.wasm")))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    }

    fn preparation_stamp(&self, digest: &str) -> Option<String> {
        let hex = digest.strip_prefix("sha256:")?;
        let signature = self.directory.join(format!("{hex}.signature.json"));
        let evidence = bounded_json::<crate::artifact_signature::Evidence>(&signature);
        let root = evidence
            .filter(|e| crate::artifact_signature::key_id_valid(&e.key_id))
            .map(|e| self.trust_roots.join(format!("{}.json", e.key_id)));
        let stamp = |path: &std::path::Path| {
            std::fs::metadata(path)
                .ok()
                .map(|m| (m.len(), m.modified().ok()))
        };
        Some(format!(
            "{:?}",
            (
                stamp(&signature),
                stamp(&self.directory.join(format!("{hex}.wasm"))),
                root.as_deref().and_then(stamp)
            )
        ))
    }

    fn preparation_candidates(
        &self,
        handled: &std::collections::HashSet<String>,
    ) -> Vec<(String, String)> {
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                if !path.file_name()?.to_str()?.ends_with(".signature.json") {
                    return None;
                }
                let name = path
                    .file_name()?
                    .to_str()?
                    .strip_suffix(".signature.json")?;
                if handled.contains(&format!("sha256:{name}")) {
                    return None;
                }
                let evidence = bounded_json::<crate::artifact_signature::Evidence>(&path)?;
                if evidence.provenance.artifact_digest != format!("sha256:{name}") {
                    return None;
                }
                Some((
                    evidence.provenance.revision,
                    evidence.provenance.artifact_digest,
                ))
            })
            .collect()
    }

    fn ready(&self) -> bool {
        std::fs::read_dir(&self.directory).is_ok()
    }

    fn verify_artifact(&self, revision: &str, digest: &str, raw: &[u8]) -> bool {
        use crate::artifact_signature::{Evidence, TrustRoot, key_id_valid, verify};
        let Some(hex) = digest.strip_prefix("sha256:") else {
            return false;
        };
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Some(evidence) =
            bounded_json::<Evidence>(&self.directory.join(format!("{hex}.signature.json")))
        else {
            return false;
        };
        if !key_id_valid(&evidence.key_id) {
            return false;
        }
        let Some(root) =
            bounded_json::<TrustRoot>(&self.trust_roots.join(format!("{}.json", evidence.key_id)))
        else {
            return false;
        };
        verify(&root, &evidence, revision, digest, raw)
    }

    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
        use std::io::Read;
        let hex = digest
            .strip_prefix("sha256:")
            .ok_or(Unavailable::NotFound)?;
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Unavailable::NotFound);
        }
        let file = std::fs::File::open(self.directory.join(format!("{hex}.wasm")))
            .map_err(|_| Unavailable::NotFound)?;
        let mut bytes = Vec::new();
        file.take(MAX_ARTIFACT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Unavailable::Failed)?;
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(Unavailable::Failed);
        }
        Ok(bytes)
    }

    fn bind(&self, _: &Context, credential: Secret) -> Result<Arc<dyn Bindings>, Unavailable> {
        Ok(Arc::new(Denied {
            _credential: credential,
        }))
    }
}

/// The largest artifact: the validation input bound of the compile path.
pub const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;

/// Wraps the platform's bindings. Log operations are captured (redacted) for the result and
/// never forwarded; every other operation goes to the platform's bindings.
pub(super) struct Capturing {
    pub(super) inner: Arc<dyn Bindings>,
    pub(super) logs: Arc<Mutex<super::redact::Logs>>,
}

impl Bindings for Capturing {
    fn call(&self, context: &Context, operation: Operation) -> Result<Reply, HostError> {
        match operation {
            Operation::Log {
                severity,
                message,
                fields,
            } => {
                // The guest's text in one buffer of its full size; it and its parts are
                // overwritten once the record holds it.
                let length = fields.iter().fold(message.len(), |length, field| {
                    length + field.name.len() + field.value.len() + 2
                });
                let mut text = String::with_capacity(length);
                text.push_str(&message);
                wipe(message);
                for field in fields {
                    for part in [" ", &field.name, "=", &field.value] {
                        text.push_str(part);
                    }
                    wipe(field.name);
                    wipe(field.value);
                }
                self.logs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push_guest(&format!("{} ", level(severity)), &text);
                wipe(text);
                Ok(Reply::Empty)
            }
            // The invocation's whole stdout joins the same record, redacted before it is
            // cut into lines; a dropped line is reported, so the host flags truncation.
            // Guest log calls keep their existing behaviour.
            Operation::Stdout { text } => {
                let kept = self
                    .logs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push_stdout(&text);
                wipe(text);
                if kept {
                    Ok(Reply::Empty)
                } else {
                    Err(HostError::LimitExceeded)
                }
            }
            other => self.inner.call(context, other),
        }
    }

    fn resolve(&self, host: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
        self.inner.resolve(host)
    }

    fn http(
        &self,
        context: &Context,
        request: &crate::host::net::PinnedRequest,
    ) -> Result<crate::host::net::Response, HostError> {
        let start = std::time::Instant::now();
        let result = self.inner.http(context, request);
        let status = result.as_ref().map_or(0, |response| response.status);
        self.logs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(&format!(
                "info http method={} host={} status={} duration_ms={}",
                request.method(),
                request.authority(),
                status,
                start.elapsed().as_millis()
            ));
        result
    }
}

fn level(level: Level) -> &'static str {
    match level {
        Level::Debug => "debug",
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::redact::{Logs, MAX_LINES, Redactor};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    struct Unused;
    impl Bindings for Unused {
        fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
            panic!("logging and stdout never reach the platform's bindings")
        }
    }

    fn capturing() -> (Capturing, Arc<Mutex<Logs>>) {
        let until = Instant::now() + Duration::from_secs(600);
        let redactor = Redactor::new(["not-in-output"], until, &AtomicBool::new(false));
        let logs = Arc::new(Mutex::new(Logs::new(redactor)));
        let capturing = Capturing {
            inner: Arc::new(Unused),
            logs: logs.clone(),
        };
        (capturing, logs)
    }

    #[test]
    fn stdout_dropped_by_the_record_is_reported_and_guest_logging_is_unchanged() {
        let context = Context::default();
        let (capturing, logs) = capturing();
        let stdout = |text: &str| Operation::Stdout { text: text.into() };
        assert!(capturing.call(&context, stdout("hello")).is_ok());
        for _ in 1..MAX_LINES {
            let log = Operation::Log {
                severity: Level::Info,
                message: "guest".into(),
                fields: Vec::new(),
            };
            assert!(capturing.call(&context, log).is_ok());
        }
        // The record is full: stdout is refused, a guest log call still succeeds.
        assert!(matches!(
            capturing.call(&context, stdout("lost")),
            Err(HostError::LimitExceeded)
        ));
        let log = Operation::Log {
            severity: Level::Info,
            message: "guest".into(),
            fields: Vec::new(),
        };
        assert!(capturing.call(&context, log).is_ok());
        let lines = logs.lock().unwrap().finish();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[0], "info hello stream=stdout");
    }
    #[test]
    fn http_records_include_only_method_host_status_and_duration() {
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
                _: &crate::host::net::PinnedRequest,
            ) -> Result<crate::host::net::Response, HostError> {
                Ok(crate::host::net::Response {
                    status: 200,
                    headers: vec![crate::host::Pair {
                        name: "secret-header".into(),
                        value: "secret-value".into(),
                    }],
                    body: b"secret-body".to_vec(),
                })
            }
        }
        let (mut capturing, logs) = capturing();
        capturing.inner = Arc::new(Http);
        let context = Context {
            grants: crate::host::Grants {
                hosts: vec!["allowed.test".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let result = crate::host::net::request(
            &capturing,
            &context,
            crate::host::net::Request {
                method: "GET".into(),
                url: "https://allowed.test/path".into(),
                headers: vec![],
                body: vec![],
            },
            std::time::Instant::now() + std::time::Duration::from_secs(1),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            crate::limits::Limits::compatibility(),
        )
        .unwrap();
        assert_eq!(result.status, 200);
        let lines = logs.lock().unwrap().finish();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("info http method=GET host=allowed.test status=200 duration_ms=")
        );
        for forbidden in ["/path", "secret-header", "secret-value", "secret-body"] {
            assert!(!lines[0].contains(forbidden));
        }
    }
}
