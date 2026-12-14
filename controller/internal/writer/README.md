# Guarded pool writes

Construct `writer.New` with the controller Kubernetes endpoint, CA-verified HTTP
transport and rotating projected-token provider used by the leader client.
`Write` is the only exported pool mutation operation. It always calls
`bindings.Set.Guard` before transport or credential access. Metadata and URL
scope come from the verified identity. The spec is trusted controller rendering,
not a tenant manifest. Informational input labels cannot override ownership;
only the test run label is propagated for shared-cluster cleanup.

Deployments and Services follow ctr-resource-ownership. Updates omit replicas,
use non-forcing server-side apply and the resource version from a fresh ownership
read. Deletes carry fresh UID/resourceVersion preconditions. Reconciliation,
leadership fencing and repair conditions remain separate tasks.

The existing leader client owns the fixed-name singleton controller Lease and
its duty-specific concurrency checks. Pool Lease writes remain rejected by the
binding guard, as required by the existing resource ownership contract; this
change does not introduce tenant Leases or an arbitrary Lease mutation API.
No dependency is added.

## Qualification

Normal `go -C controller test ./...` explicitly skips cluster qualification unless
`FS_TEST_CLUSTER=1`. To require it in the operator-approved shared namespace:

```sh
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  go -C controller test ./internal/writer -run TestClusterOwnership -count=1 -v
```

This invocation fails on missing kubectl, kubeconfig access, permissions, API
failures, or incomplete cleanup. It does not enable the separate Rust worker
cluster harness. No credentials are extracted or written. kubectl proxy uses the
existing kubeconfig identity. Each test object uses a per-run tenant-derived name
and run label. Cleanup verifies that label before deletion and verifies absence
before the test can pass.

Default namespace mode is `create`: the same command without the shared-mode
variables preflights namespace creation before mutation, then creates two
restricted fs-test-ten01-* namespaces and verifies their deletion, even on failure.
Shared mode never creates or deletes a namespace. It accepts only fs-test-* or
the operator-approved in-falcone-staging namespace. Each tenant uses its own
validated binding snapshot in shared qualification, because the production
binding loader deliberately rejects cross-tenant namespace collisions; enabling
production shared-mode binding snapshots is outside this change.

The two tenants use the same function name. Qualification checks distinct
Deployment/Service UIDs, full tenant/profile ownership, persisted restricted pod
templates and exactly four labelled objects after denied writes. Unit recording
HTTP tests separately prove that cross-tenant/unbound targets and unsupported
kinds send zero requests for create, update and delete.
