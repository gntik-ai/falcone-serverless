# Audit events v1

Version: `audit-events/v1`. The normative wire shape is
[audit-event.schema.json](audit-event.schema.json); [fixtures](fixtures/) cover
all six event types. This is a published contract, not an audit service or an
authorization implementation. Falcone owns mutation enforcement, emission,
append-only storage and authorized retrieval (ADR 0010).

Emit one event on each committed security-sensitive mutation, atomically with
that mutation (for example via a transactional outbox). Allocate `event_id` once
per mutation; retain it unchanged on delivery retries and deduplicate by it.
Different mutations get different IDs, even if their state is identical.
`occurred_at_unix_ms` records commit time, not delivery time. Consumers reject
unknown versions/types; incompatible changes require a new contract version.

The authenticated platform superadmin's internal subject UUID is `actor`;
never copy a caller-supplied identity. Scope is tenant-wide for authorization,
tenant/workspace for BYO, and global catalog for catalog mutations. A project
is a workspace. Global catalog records must remain restricted to superadmins;
visibility does not grant tenants access to global audit history.

| Event | Data semantics |
| --- | --- |
| `oci_authorization.grant` | Before/after tenant authorization (`none`, `all`, or explicit selected workspace UUIDs); access expands. |
| `oci_authorization.revoke` | Before/after authorization; access contracts. Grace window bounds admission draining. |
| `oci_authorization.byo_flag` | Before/after project BYO permission, including disabling it. |
| `catalog.register` | Immutable entry UUID, kind, pinned digest, initial lifecycle and visibility. Resolve name/version through the catalog, not free text in audit. |
| `catalog.lifecycle_change` | Entry UUID and before/after lifecycle, including explicit invocation blocking. |
| `catalog.visibility_change` | Entry UUID and before/after visibility. |

Authorization events record the acknowledged residual-risk text version as a
positive integer. Grant uses zero grace; revocation records the operator's
chosen grace window (0–86400 seconds). A selected-to-selected change that both
adds and removes projects emits a grant and revoke under the same transaction,
with separate event IDs. Producers validate direction, actual state changes,
workspace ownership and authorization; schema validation cannot establish them.

Lifecycle states follow ADR 0010: deprecated requires `window_end` (Unix
milliseconds) and a replacement UUID; otherwise these are null.
`block_invocations` is meaningful only for disabled entries. Visibility with
`global=true` has empty allowlists; otherwise tenant UUIDs and tenant/workspace
pairs form the allowlist. Producers enforce these state invariants and allowed
transitions against catalog state.

All objects are closed. Identifiers are internal UUIDs, never opaque execution
handles, credential IDs or external subject strings. Strings are limited to
fixed vocabulary, UUIDs and SHA-256 digests. No messages, reasons, URLs, source
locations, request bodies, headers, environment, signatures, credentials or
secret values are permitted. Resolve metadata under separate authorization;
do not redact into arbitrary extra fields. Typed fields cannot prevent a
malicious producer from encoding data into an identifier: producers must source
IDs from trusted records. The redaction regression test replaces every fixture
field with unrestricted text and probes nested objects for secret-bearing
extensions, requiring rejection. Fixtures contain only synthetic metadata.

Run `cargo test -p falcone-serverless-worker --test audit_event_contract --locked`.
No runtime or cluster behavior changes in this contract publication.
