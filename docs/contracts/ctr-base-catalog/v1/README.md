# ctr-base-catalog v1

The normative entry wire format is [entry.schema.json](entry.schema.json).
Fixtures cover `wasm-profile` and `oci-base`. This publishes a contract and an
executable reference in `worker/tests/base_catalog_contract.rs`, not persistence
or API enforcement. Falcone owns those implementations.

`name@version` is a globally unique immutable identity across both kinds. Its
entry UUID, kind, digest, source and verification record cannot be rewritten;
new content or verification requires a new version and UUID. Digests are mandatory
SHA-256 pins. Registry sources identify the original digest-pinned artifact;
recipe sources identify a trusted build recipe, never a tenant Dockerfile or hook.
The verification record records optional signature verification and WAS-03 evidence;
enabling a Wasm profile requires that evidence. Producers verify evidence authenticity
and that source and verification refer to the pinned digest.

Lifecycle follows ADR 0010 D8: draft → enabled → deprecated → retired, or disabled.
Deprecated entries require a window end (Unix milliseconds) and replacement UUID;
other states carry nulls. Invocation blocking is explicit and only for disabled.
Replacement must exist, differ from this entry and have the same kind. A new
function or base switch requires enabled; an already pinned base may be retained
for new revisions while deprecated and before window end. No automatic rebasing.

`defaults` declares per-mode, per-language aliases targeting this enabled entry.
Producers enforce uniqueness across the catalog and update affected entries
atomically. Resolve aliases at deploy after visibility filtering and pin the
revision. An invisible target is unavailable, with the same response as a missing
alias. Defaults do not grant visibility or OCI authorization.

Visibility is explicitly materialized: global=true with empty lists is the
registration default. Otherwise tenant IDs and tenant/workspace pairs form a
union allowlist. A project is a workspace. Tenant-only reads do not inherit
project-specific grants. Scope comes from authenticated context; project ownership
must be verified. Apply the reference visibility filter BEFORE lookup, search,
sorting, pagination, totals, facets, defaults and errors. Missing and invisible
entries return identical not_found responses. Hidden entries must not affect
counts, cursors, error details or response metadata. Never expose the unfiltered
catalog or global mutation history to tenant/project callers. OCI authorization
is an additional admission requirement, never implied by visibility.

Only an authenticated platform superadmin may mutate the catalog, including
registration, lifecycle, visibility and default changes. This is a mandatory
Falcone conformance requirement; tenant admins cannot mutate it. There is no
hard-delete or immutable-metadata update operation in v1. Retire/disable instead.

[mutations.json](mutations.json) exhaustively maps supported operations to exactly
one event. [mutation-event.schema.json](mutation-event.schema.json) reuses the
published audit-events/v1 catalog shapes and defines `catalog.defaults_change`
with before/after alias lists. Compound requests emit one event for each changed
operation and entry; no-op/refused operations emit none. Commit each event atomically
with its mutation, allocate a unique event_id once, preserve it on delivery retries,
and deduplicate by that ID. Actor comes from authenticated superadmin identity,
never request data. Catalog events have global_catalog scope and superadmin-only
retrieval. Apply the audit-events/v1 redaction and storage requirements. Producers
validate before/after state and actual changes. Every future mutation kind needs
a mapping, schema branch, fixture and conformance test before publication.

Run `cargo test -p falcone-serverless-worker --test base_catalog_contract --locked`.
No runtime behavior changes, so cluster qualification is not applicable.

The image intake service must authenticate platform calls using
[platform service identity v1](../../platform-service-identity/v1/README.md),
with the reserved `image-intake` callee audience.
