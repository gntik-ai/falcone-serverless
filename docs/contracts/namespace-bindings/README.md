# ctr-namespace-bindings v1

The operator-owned snapshot maps authenticated tenants to preprovisioned Wasm
pool namespaces and an optional `oci_namespace`. Existing snapshots without that
field remain valid and cannot authorize OCI materialization. A supplied OCI
namespace must be a nonempty Kubernetes namespace name; null is invalid.

The controller validates the whole snapshot before exposing mappings. In addition
to the schema, it rejects duplicate tenant/profile bindings and namespaces claimed
by different tenants, including collisions between Wasm and OCI bindings.
Namespaces may be shared by bindings of the same tenant. Namespace placement mode
and OCI authorization are independent gates (ADR 0011 and ADR 0010).

OCI writes must pass `Set.GuardOCI` with an exact tenant/namespace match. The
writer still enforces ownership, leadership and concurrency checks. Reconciliation
wiring and OCI rendering remain separate work; this contract adds no Kubernetes
permissions or namespace creation.
