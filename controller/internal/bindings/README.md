# Namespace binding guard

`Load` consumes the operator-owned JSON snapshot specified by
[ctr-namespace-bindings v1](https://github.com/gntik-ai/falcone/blob/main/docs/contracts/serverless/namespace-bindings/README.md)
with a local [schema and fixtures](../../../docs/contracts/namespace-bindings/v1/namespace-bindings.schema.json). It validates the whole
snapshot, including optional OCI namespaces and namespace collisions across
both kinds of binding. A failed replacement must stop work or retain the last
validated snapshot; it must never install partial mappings.

Call `Set.Guard` for each Wasm pool create, update or delete, using authenticated
tenant identity and trusted desired-state profile, namespace and generation.
The writer receives only the verified target and derived identity. It must use
that target for the Kubernetes URL and ownership metadata. No label, function
name or raw payload field can select the target. An absent set refuses all work.
There is no namespace fallback, and this package creates no namespaces.

Names and annotations follow [ctr-resource-ownership](../../../docs/contracts/resource-ownership.md).
The pool identity is the tenant/profile tuple already required by that contract,
without assuming ADR 0007's proposed capacity-sharing policy. Full owner annotations
must be compared even when a hash matches. Deployments and Services share the
contract's hashed name, in separate Kubernetes resource collections.

The contract defines only singleton controller Leases, with fixed names and
controller-namespace/duty ownership, not tenant pool Leases. The pool guard
therefore rejects Lease writes. Existing leader-election validation remains in
`internal/leader`; this package does not change it or introduce tenant Leases.

This library is not wired into reconciliation yet (TEN-01.t7). The concrete
[Kubernetes writer](../writer/README.md) makes the guard unavoidable and performs
fresh ownership reads and concurrency checks. Reconcile leadership fencing
remains TEN-01.t7 work. This placement guard alone never authorizes adoption or
deletion of an existing object. OCI
placement/rendering and create/shared mode activation are separate work.

`Set.GuardOCI` checks the authenticated tenant and exact namespace against only
`oci_namespace` before calling the writer. Missing OCI bindings never fall back
to a Wasm pool namespace. It derives revision ownership under the same resource
ownership contract; it does not establish OCI authorization or egress readiness.
