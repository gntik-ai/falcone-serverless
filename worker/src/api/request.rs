//! The execute message and the checks that admit it to the Wasm worker.

use super::grants::{Grant, GrantVersion, SecretRef, all_valid};
use super::projection::Projection;
use super::refusal::{Code, Reason, Refusal};
use super::types::{Deadline, Id, NonEmpty, Positive, RuntimeMode, Seconds, Version};
use super::wire::{constant, present, redacted};
use super::{Attribution, Refused, Rejection, constraint};
use serde::de::{Error as _, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

constant!(ExecuteType, "execute");

/// The size budget of a request body: `max-host-to-guest-bytes` in `worker/wit/host.wit`.
const MAX_BODY_BYTES: usize = 1_048_576;

/// The most secrets one attempt may name.
pub const MAX_SECRETS: usize = 16;
/// The most characters of a secret name or version.
const MAX_SECRET_REF_CHARS: usize = 256;

/// The secrets the verified revision names for this attempt: references, never values. The
/// object is closed and carries its own version.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    version: Version,
    refs: Vec<SecretRef>,
}
redacted!(Secrets);

impl Secrets {
    fn valid(&self) -> bool {
        let short = |text: &str| text.chars().count() <= MAX_SECRET_REF_CHARS;
        let mut names = std::collections::HashSet::new();
        (1..=MAX_SECRETS).contains(&self.refs.len())
            && self.refs.iter().all(|reference| {
                short(reference.name())
                    && reference.version().is_none_or(short)
                    && names.insert(reference.name())
            })
    }
}

/// The most characters of a signed credential.
const MAX_SIGNED_CREDENTIAL_CHARS: usize = 16 * 1024;

/// The signed form of the attempt's credential, as Falcone issued it. It authenticates the
/// worker's secret fetch: the worker forwards it unchanged and never reads it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SignedCredential(String);
redacted!(SignedCredential);

impl SignedCredential {
    fn valid(&self) -> bool {
        !self.0.is_empty() && self.0.chars().count() <= MAX_SIGNED_CREDENTIAL_CHARS
    }
}

/// The ctr-execution-credential v1 claims. The signed encoding belongs to that contract.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    iss: NonEmpty,
    aud: NonEmpty,
    tenant: NonEmpty,
    workspace: NonEmpty,
    pool_profile: NonEmpty,
    revision: NonEmpty,
    activation: NonEmpty,
    attempt: NonEmpty,
    iat: Seconds,
    exp: Seconds,
    allowed_capabilities: Vec<Grant>,
}
redacted!(Credential);

/// The invocation identity (`falcone:host/invocation-context`); `attempt-id` is `attempt_id`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    invocation_key: Id,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    idempotency_key: Option<Id>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    correlation_id: Option<Id>,
}
redacted!(Invocation);

/// Temporal identity supplied by the dispatcher for functions.invoke attempts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityIdentity {
    pub workflow_id: NonEmpty,
    pub run_id: NonEmpty,
    pub activity_id: NonEmpty,
}
redacted!(ActivityIdentity);

/// The legacy `main(params)` object: `__ow_*` request fields beside the action parameters.
#[derive(Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Params(Map<String, Value>);
redacted!(Params);

impl<'de> Deserialize<'de> for Params {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let map = Map::<String, Value>::deserialize(input)?;
        let strings = |key: &str| map.get(key).is_none_or(Value::is_string);
        let objects = |key: &str| map.get(key).is_none_or(Value::is_object);
        let headers = map.get("__ow_headers").is_none_or(|value| {
            value
                .as_object()
                .is_some_and(|headers| headers.values().all(Value::is_string))
        });
        if strings("__ow_method")
            && strings("__ow_path")
            && strings("__ow_body")
            && objects("__ow_query")
            && headers
        {
            Ok(Self(map))
        } else {
            Err(D::Error::custom("invalid value"))
        }
    }
}

impl Params {
    /// The legacy inputs rejected before invocation: nothing runs for any of them.
    fn check(&self) -> Result<(), Refusal> {
        let invalid = |reason| Refusal::new(Code::InvalidRequest, reason);
        if !self.0.contains_key("__ow_path") {
            return Err(invalid(Reason::MissingPath));
        }
        let Some(body) = self.0.get("__ow_body").and_then(Value::as_str) else {
            return Ok(());
        };
        if body.len() > MAX_BODY_BYTES {
            return Err(Refusal::new(Code::RequestTooLarge, Reason::BodyTooLarge));
        }
        if self.json_content_type() && serde_json::from_str::<IgnoredAny>(body).is_err() {
            return Err(invalid(Reason::NonJsonBody));
        }
        Ok(())
    }

    fn json_content_type(&self) -> bool {
        self.0
            .get("__ow_headers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .filter_map(|(_, value)| value.as_str())
            .any(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    Http,
    Job,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteRequest {
    version: Version,
    #[serde(rename = "type")]
    message: ExecuteType,
    activation_id: Id,
    attempt_id: Id,
    attempt_number: Positive,
    /// Immutable revision from Falcone's first durable admission, on every attempt.
    admitted_revision: Id,
    deadline: Deadline,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) execution_kind: Option<ExecutionKind>,
    invocation: Invocation,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) activity: Option<ActivityIdentity>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    workspace: Option<NonEmpty>,
    credential: Credential,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    signed_credential: Option<SignedCredential>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    secrets: Option<Secrets>,
    pub(super) projection: Projection,
    params: Params,
}
redacted!(ExecuteRequest);

impl Credential {
    /// Every claim string. These are the values redaction must keep out of any output.
    fn secrets(&self) -> Vec<String> {
        let mut out: Vec<String> = [
            &self.iss,
            &self.aud,
            &self.tenant,
            &self.workspace,
            &self.pool_profile,
            &self.revision,
            &self.activation,
            &self.attempt,
        ]
        .iter()
        .map(|claim| claim.as_str().to_owned())
        .collect();
        for grant in &self.allowed_capabilities {
            grant.push_strings(&mut out);
        }
        out
    }
}

impl ExecuteRequest {
    /// The claim strings of the credential and its signed form, for redaction. Bounded by
    /// the request size.
    pub(super) fn credential_secrets(&self) -> Vec<String> {
        let mut secrets = self.credential.secrets();
        secrets.extend(self.signed_credential());
        secrets
    }

    /// The signed form of the credential, for the secret fetch only.
    pub(super) fn signed_credential(&self) -> Option<String> {
        self.signed_credential.as_ref().map(|token| token.0.clone())
    }

    /// The credential claims as JSON, for the host binding layer.
    pub(super) fn credential_json(&self) -> String {
        serde_json::to_string(&self.credential).unwrap_or_default()
    }

    /// The named secrets with the version each one pins, if any.
    pub(super) fn secret_refs(&self) -> Vec<(String, Option<String>)> {
        self.secrets
            .iter()
            .flat_map(|secrets| &secrets.refs)
            .map(|reference| {
                (
                    reference.name().to_owned(),
                    reference.version().map(str::to_owned),
                )
            })
            .collect()
    }

    /// The legacy `main(params)` object as JSON bytes.
    pub(super) fn params_json(&self) -> Vec<u8> {
        serde_json::to_vec(&self.params.0).unwrap_or_default()
    }

    /// The trusted host context. Capability scopes are those the revision declares and the
    /// credential allows.
    pub(super) fn host_context(&self) -> crate::host::Context {
        let credential = super::grants::to_host(&self.credential.allowed_capabilities);
        crate::host::Context {
            grants: super::grants::intersect(&self.projection.host_grants(), &credential),
            tenant: self.credential.tenant.as_str().to_owned(),
            workspace: self.credential.workspace.as_str().to_owned(),
            invocation_key: self.invocation.invocation_key.as_str().to_owned(),
            attempt_id: self.attempt_id.as_str().to_owned(),
            idempotency_key: self
                .invocation
                .idempotency_key
                .as_ref()
                .map(|key| key.as_str().to_owned())
                .unwrap_or_default(),
        }
    }

    pub(super) fn request_deadline_millis(&self) -> u64 {
        self.deadline.unix_millis()
    }

    pub(super) fn activation_id(&self) -> &Id {
        &self.activation_id
    }

    pub(super) fn attempt_id(&self) -> &Id {
        &self.attempt_id
    }

    pub(super) fn attempt_number(&self) -> Positive {
        self.attempt_number
    }

    fn attribution(&self) -> Attribution {
        Attribution {
            activation_id: self.activation_id.clone(),
            attempt_id: self.attempt_id.clone(),
            attempt_number: self.attempt_number,
            projection: Box::new(self.projection.clone()),
        }
    }

    /// Admission on the Wasm worker, in this order: enforce the durable revision pin; a
    /// runtime mode other than `wasm` is
    /// refused; the grants must match their schemas' versions; the credential is bound to the
    /// request; the legacy inputs are checked. Nothing is invoked on any error.
    pub(super) fn admit(self) -> Result<Self, Rejection> {
        let refuse = |request: &Self, refusal| {
            Rejection::Refused(Refused::new(refusal, Some(request.attribution())))
        };
        if self.admitted_revision != self.projection.revision {
            return Err(refuse(
                &self,
                Refusal::new(Code::InvalidRequest, Reason::RevisionPinMismatch),
            ));
        }
        if self.projection.runtime_mode != RuntimeMode::Wasm {
            let refusal = Refusal::new(Code::RuntimeModeNotSupported, Reason::RuntimeModeNotWasm);
            return Err(refuse(&self, refusal));
        }
        self.projection.check()?;
        if !all_valid(&self.credential.allowed_capabilities, GrantVersion::V010) {
            return Err(constraint("credential.allowed_capabilities").into());
        }
        if self
            .signed_credential
            .as_ref()
            .is_some_and(|token| !token.valid())
        {
            return Err(constraint("signed_credential").into());
        }
        if self
            .secrets
            .as_ref()
            .is_some_and(|secrets| !secrets.valid())
        {
            return Err(constraint("secrets.refs").into());
        }
        if !(self.activation_id.same_as(&self.credential.activation)
            && self.attempt_id.same_as(&self.credential.attempt)
            && self.projection.revision.same_as(&self.credential.revision))
        {
            return Err(constraint("credential.binding").into());
        }
        // Task input can assert a workspace, but never selects the execution scope.
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace != &self.credential.workspace)
            || self.params.0.get("workspace").is_some_and(|workspace| {
                workspace.as_str() != Some(self.credential.workspace.as_str())
            })
        {
            return Err(refuse(
                &self,
                Refusal::new(Code::InvalidRequest, Reason::WorkspaceMismatch),
            ));
        }
        self.params
            .check()
            .map_err(|refusal| refuse(&self, refusal))?;
        Ok(self)
    }
}
