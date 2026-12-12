# ctr-pool-status-report v1.3

Additive minor revision of v1. The schema preserves v1, v1.1 and v1.2 branches.
The existing encoder continues emitting v1.2 when no OCI prerequisite result is
provided and no revision materialization field is set. With either extension it
emits v1.3. Rollback removes the new fields.

`oci` carries the authenticated tenant's `tenantID`, prerequisite `mode`, stable
`reasons`, and optionally the configured `pullSecretName` (name only). Each pool
report for a tenant carries that tenant's result. The mode is exactly `disabled`,
`blocked` or `enabled`. Disabled results have no reasons or Secret name; enabled
results have no reasons; blocked results list every observed unmet prerequisite.

Reasons: `oci_namespace_missing`, `pull_secret_reference_missing`,
`pull_secret_absent`, `pull_secret_unverified`,
`network_policy_enforcement_unconfirmed`. Without a namespace, scoped lookups are
skipped; Secret presence cannot be evaluated and does not add a separate reason.
A missing Secret reader in a bound namespace is unverified. Checker errors,
negative results, a different namespace, and no checker all fail closed.

OCI entries in `revisions` may add `materialized`: both the revision Deployment
and headless Service were observed to exist. `ready` is Deployment readiness
(current observed generation, positive desired replicas, and ready replicas at
least desired). These observations are independent of mode. Read errors must be
returned to the caller, never published as successful absence. This feature
performs no resource writes or deletion, and does not change Wasm observations.

The controller library consumes the operator-owned namespace binding and chart
values (`oci.enabled` and the top-level `platformRegistryPullSecretName`). No
chart value, annotation or tenant claim can prove enforcement. Only an injected
in-process checker positively naming the bound namespace can do so. No default
checker or runtime adapter is wired; this change does not enable OCI deployment.
`enabled` describes prerequisites, not superadmin authorization or admission.

`oci.json` illustrates a blocked tenant whose existing revision remains ready.
R3 second review and explicit operator approval are required before merge.
