# OCI function semantics

Wasm is the default runtime mode. OCI is never a fallback. A function explicitly
selects OCI on an immutable revision; failed Wasm qualification does not switch
its mode. Moving to OCI requires a new revision in an authorized project.

This developer guide describes the contract selected by
[ADR 0010](adr/0010-oci-execution-mode-and-base-catalog.md), with namespace placement
from [ADR 0011](adr/0011-namespace-placement-mode.md). It is not evidence that OCI
runtime isolation or deployment has been qualified.

## Contract and handler expectations

Implement the versioned [OCI function contract](contracts/oci-function-contract/README.md)
and its schemas. Run an HTTP server listening only on `127.0.0.1:$PORT`; `PORT` is
mandatory, with no default. Provide `GET /healthz` returning HTTP 200 and
`POST /invoke` accepting JSON `{params, context}`. Context contains only the opaque
per-attempt `handle`, `invocationId` and UTC `deadline`. Do not infer identity or
permissions from the handle.

Return HTTP 200 with JSON `{status, result, logs}` for accepted invocations,
including application errors: `status` is `success` or `error`, `result` is a JSON
value, and `logs` is a string. These envelope semantics are the contract's
provisional legacy baseline. Reject malformed requests with HTTP 400 and oversized
params with HTTP 413. Params and result each have a 6,000,000-byte compact UTF-8
JSON limit; logs have a 256,000-byte UTF-8 limit including the explicit
`[TRUNCATED]` suffix when truncated. Follow the linked contract for exact framing,
validation, binding and shutdown rules. Handle SIGTERM within 10 seconds. The root
filesystem is read-only; only bounded `/tmp` scratch space is writable.

## Warm reuse notice

OCI uses warm reuse within one revision. There is no fresh per-invocation state:
memory, globals and `/tmp` can persist across invocations of the same revision.
Single-use pods are deferred. Do not rely on either a clean process for each call
or on persisted local state surviving a restart, scale-down or replacement.

Initialize and clear request-specific data explicitly. Avoid retaining sensitive
request data in globals or scratch files, and use platform storage for durable
state. Each attempt's opaque capability handle expires with that attempt; retaining
it does not retain authorization. Warm reuse must be shown before deploy.

## Authorization and shared-kernel risk

Only the platform superadmin can authorize OCI for a tenant's projects (Falcone
workspaces), for all projects or selected projects. Tenant admins cannot enable it.
Falcone enforces authorization at deploy, promotion and every admission path,
including retries, and audits authorization changes. BYO permission is an
additional superadmin-controlled project flag.

Image-intake consumers can read the immutable
[OCI authorization contract snapshot](contracts/oci-authorization/v1/README.md)
offline, with checked upstream provenance and content digests. Contract
availability does not establish live authorization access or unblock #141's
other prerequisites, especially Falcone #1363.

OCI containers share the node kernel. A kernel or container-runtime escape can
compromise the node and co-scheduled pods; microarchitectural side channels remain
possible between tenants. Restricted pods are not equivalent to the Wasm boundary.
The superadmin acknowledges this versioned residual risk when authorizing OCI.

Pods are single-revision, non-root, with restricted Pod Security, seccomp
`RuntimeDefault`, a read-only root filesystem and bounded resources. NetworkPolicy
enforcement is mandatory: OCI is blocked when it cannot be confirmed. Namespace
placement follows ADR 0011: dedicated tenant OCI namespaces in `preprovisioned` or
`create` mode; `shared` mode additionally requires the superadmin's explicit
"OCI in shared namespace" authorization. These controls do not remove shared-kernel
risk.

## Catalog bases and BYO images

An OCI function image must be built FROM a superadmin-managed catalog base visible
to the project, unless the project has BYO permission. A new function or base
switch requires an `enabled` base. A new revision already pinned to a `deprecated`
base may keep it only until `window_end`. Retired and disabled bases refuse new
revisions. Bases and images are pinned by digest; no automatic rebasing occurs.

The trusted assembler layers source or prebuilt artifacts without RUN steps or
tenant hooks. Alternatively, tenant CI builds from the catalog base digest and
intake verifies its base layers. Falcone never runs tenant Dockerfiles or build
hooks. Catalog image signature verification follows the catalog entry's policy.

BYO requires the separate project flag, a valid signature, a platform-mirror copy
and an advisory scan record. Its revision records `base.kind: byo`, the image
digest, signer identity and attestation reference. BYO is exempt only from catalog
membership and base lifecycle checks; OCI authorization and runtime controls still
apply. Every image is copied into the platform intake mirror, and kubelets pull
only from that mirror, never tenant registries.

## Capability access through the shim

Use the trusted shim's localhost capability API, mirroring the versioned
`falcone:host` capabilities, for platform storage, allow-listed HTTP, events,
workflows and logging. The shim and egress gateway mediate capability access;
tenant containers do not receive unrestricted platform or network access.

The dispatcher authenticates the shim over mutually authenticated TLS before
sending an execution credential or request. The shim identity is mounted only in
the shim container. The separate shim-to-handler localhost hop never carries the
execution credential: the container receives only the opaque per-attempt handle.
The credential stays outside tenant memory. Secrets remain in the host binding
layer unless a reviewed, narrow grant exposes one. A handle cannot extend a grant
beyond its attempt.
