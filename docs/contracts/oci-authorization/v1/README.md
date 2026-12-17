# Pinned OCI authorization input for image intake

The immutable [upstream README](upstream/README.md),
[schema](upstream/oci-authorization.v1.schema.json), and
[disabled-tenant fixture](upstream/fixtures/disabled-tenant.json) are exact bytes
from [Falcone merge commit a94b3238bc5459f9cd2739fb9f985e73ea8fc935](https://github.com/gntik-ai/falcone/tree/a94b3238bc5459f9cd2739fb9f985e73ea8fc935/docs/contracts/serverless/oci-authorization),
merged PR #2132. [provenance.json](provenance.json) records upstream paths, Git
blob IDs and SHA-256 digests. Do not edit the copied files; a future upstream
revision requires a separately reviewed snapshot.

Offline consumers resolve the schema relative to this directory; its URN is an
identifier, not a network retrieval requirement. Run
`cargo test -p falcone-serverless-worker --test oci_authorization_contract --locked`
to verify copied bytes and schema conformance without upstream access.

The normative payload is raw superadmin settings, version 1. Preserve
`none` (no workspace), `selected` (only listed tenant-owned workspaces), and
`all` (every current and future tenant workspace). In `all`, listed entries
configure BYO exceptions; unlisted workspaces have BYO disabled. BYO needs
registered signing keys scoped to that workspace. Keys confer no authority
outside it. Risk acknowledgement and revocation grace retain the upstream
semantics; schema validity alone does not establish workspace ownership,
unique workspace/key identities, valid SPKI PEM, current risk acknowledgement,
or live authorization.

The upstream superadmin GET/PUT routes expose raw settings. The tenant effective
projection omits signing keys and the raw acknowledged risk version; it is not
sufficient for trusted BYO verification. This snapshot does not grant intake
access to raw settings or define a privileged service endpoint. Missing authority
or an unsupported access path must be reported and intake must remain fail closed.
Do not infer keys or permissions from the tenant projection.

This delivers only #484's contract availability prerequisite. #141 remains gated
on its separate unfinished predecessors, especially gntik-ai/falcone#1363.
Reassess all prerequisites after merge. No live authorization integration,
runtime deployment, OCI enablement, credentials or account changes are included.
After merge, record the merged local revision alongside the upstream revision
and digests in provenance.json as delivery evidence (the local revision cannot
be embedded in its own commit). Rollback is a revert before dependent consumers
adopt this snapshot, retaining fail-closed intake.
