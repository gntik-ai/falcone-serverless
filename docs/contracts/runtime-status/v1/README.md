# ctr-runtime-status-model v1

`runtime-status.schema.json` publishes the backend-neutral tenant response for
OpenAPI 3.1 generation (reference it directly as a response schema). Both a normal
status response and a runtime-unavailable response use this shape; unavailable
has state `unavailable` and reason `runtime_unavailable`. Transport status codes
and endpoint integration belong to gntik-ai/falcone.

The executable reference is `controller/internal/status/poolstatus/runtime.go`.
The authenticated binding supplies the expected pool, runtime mode and desired
generation. Only accepted, freshness-fenced reports may be passed to it; missing
or stale reports are represented by nil. Deletion takes precedence over disabled,
then admission failures, OCI failures, generation progress, capacity and replica
progress. Active includes a pool scaled to zero. This projection does not mark
deletion complete: Falcone consumes verified absence evidence separately.

Admission supplies only `oci_not_authorized`, `base_disabled` or `base_mismatch`.
OCI observation reasons follow ctr-pool-status-report. Unknown free text is never
returned. Tenant responses contain no object identities, revisions, registry
paths or images (including platform and tenant images), or raw diagnostics.

The operator projection is a separately authorized call returning `{status, pool}`:
`status` references this schema and `pool` references
`../../pool-status/v1.2/pool-status.schema.json`. It checks the authoritative pool
binding and validates the report. Never expose this wrapper on tenant endpoints.
The caller enforces operator authorization; this package defines no HTTP routes.
