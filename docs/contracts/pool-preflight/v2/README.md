# Installer preflight contract

`pool-preflight/v2` is the standalone installer report for #120. It is separate
from the unchanged controller startup `pool-preflight/v1`. Inputs use
[chart values v3](../../serverless-chart-values/chart-values.v3.schema.json).
No installer, cluster reads, access reviews, grants or installation are implemented
by this contract change.

The required `installer.prerequisites` input object has six categories:
`namespace` (a nonempty array of named assertions), `gateway`, `storage`, `broker`,
`rbac` and `network-policy-enforcement`. Each named entry requires boolean
`attestation: true`; missing, false, null and unknown values are rejected.
Network enforcement additionally requires a nonblank `evidenceRef`. References
identify operator records, never credentials; their content is not evaluated.
Namespaces cover the controller and every rendered workload namespace. The
optional `installer.controllerWorkload` identifies one Deployment by namespace
and name; if absent, every pod template is treated as a guest worker. Existing
chart prerequisite name references remain unchanged and retain their old meaning.

Output `manifestAudit` holds a result and failures identified by `objectRef`,
`rule` and `reason`. An audit failure before API calls can report an empty checks
array. `configError` represents malformed values or other configuration failures.
`checks` identify namespace, API group, resource, kind and verb. An allowed review
has state `verified`; denied, error and unknown (unevaluable) results have state
`failed`. A verified review proves only permission for that access, never the
existence of a prerequisite. `reason` names the failure without API response
contents or secrets.

`prerequisites` output entries identify kind, name, state, reason and optional
`evidenceRef`. Affirmative assertions have state `attested`, never `verified`.
Missing, negative and unrecognised assertions produce `failed` entries naming the
category. A failed entry may have an empty name when none was supplied. Network
entries marked attested require the evidence reference.

A passed report requires a passed manifest audit with no failures, at least one
review, every review allowed and verified, all six categories attested and no
configuration error. A failed report must contain a failing criterion. The
schema checks category coverage; checking every rendered kind/namespace/verb and
matching assertions to rendered namespaces remains #120's responsibility.

The golden `valid/installer-golden.json` and negative fixtures pin these fields.
The same evidence body, without `schemaVersion`, is the optional operator-only
`installerPreflight` field in pool-status revision 1.4. It does not change traffic
readiness, authorization, absence verification or OCI prerequisites.

Consumers must explicitly select these new versions; earlier schema files,
startup report types and pool status encoders/validators are unchanged. Pin these
schema paths and their merged commit when implementing #120; no new report field
is needed. Merge the definitions before queueing that consumer. Reverting the new
versions is safe only before consumers adopt them.
