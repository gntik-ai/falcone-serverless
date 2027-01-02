# WAS-01 Kubernetes and namespaced-permission evidence

This report records ac3 observations and checks the ac1 command plan. It never produces
WAS-01 go approval: ac2, real OpenShift, selected pins and guest evidence are absent.
It is not connected to the worker runtime and does not change versions.toml.

The targets are `k8s-1.37`, `k8s-1.36` and `openshift-4.20`. An exact, validated
`/version` gitVersion is retained, including a suffix such as `v1.36.4+k3s1`.
A passed `kubernetes-version` means **recorded**, not supported or qualified.
For example, `v1.35.0`, `v1.370.0` and `v2.37.0` are recorded but fill no target cell.
The shared cluster is k3s, a stand-in only; it supplies no OpenShift evidence.
Each matching Kubernetes cell is failed if any ac3 item failed, passed only when
all ac3 items passed, and otherwise unverified. Unmatched cells stay unverified.
Without a recorded version, any ac3 failure marks both Kubernetes cells failed;
the OpenShift cell stays unverified.

## Item inventory

- `plan-namespaced-only`
- `kubernetes-version`
- `can-get-deployments.apps`, `can-create-deployments.apps`, `can-update-deployments.apps`, `can-delete-deployments.apps`
- `can-get-services`, `can-create-services`, `can-update-services`, `can-delete-services`
- `can-get-leases.coordination.k8s.io`, `can-create-leases.coordination.k8s.io`, `can-update-leases.coordination.k8s.io`, `can-delete-leases.coordination.k8s.io`
- `openshift-4.20`
- `pin-engine`, `pin-architecture`, `pin-wasi`, `pin-compiler`
- `guest-install`, `guest-execute`, `guest-interrupt`

Items start unverified. Passing requires validated evidence. Unknown IDs, duplicate
or malformed lines and inconsistent summaries/cells are rejected on report parsing.
Reports use a version header, tab-separated item lines (ID, verdict, reason, evidence),
derived cell lines and a summary listing every item or target that has not passed.
Only a version, `yes`, or `allow-listed-plan` can be evidence; diagnostics are never evidence.

## Fixed reason codes

| Code | Meaning |
| --- | --- |
| `not-probed` | No cluster observation was made. |
| `recorded` | A valid exact gitVersion was recorded. |
| `allowed` | can-i returned yes with exit zero. |
| `denied` | can-i returned `no` or `no - <reason>` with exit zero or one; the reason text is discarded. |
| `probe-error` | Execution, timeout, oversized output or an unrecognized response. |
| `forbidden` | A line-anchored kubectl Forbidden diagnostic on stderr. |
| `invalid-version` | Missing or malformed gitVersion; nothing is recorded. |
| `openshift-not-available` | No real OpenShift cluster evidence. |
| `no-pin-selected` | Engine, architecture, WASI and compiler pins are not selected. |
| `not-collected` | Guest install, execute and interrupt evidence is not collected. |
| `plan-safe` | Every command matches the exact allow-list. |
| `plan-rejected` | The plan violates the allow-list. |

No arbitrary reason text is accepted. Stderr is drained with bounded memory (8192 bytes
retained per stream), classified and discarded. Overflow fails closed as probe-error,
even if a Forbidden marker is beyond the bound. The call deadline kills the child
process group; output never extends the deadline. Stderr cannot supply passing evidence.

## Offline and operator-only modes

`was01_ac3_report` in `worker/tests/was01_cluster.rs` writes a report beneath
`CARGO_TARGET_TMPDIR`. Leave either `FS_WAS01_CLUSTER` or `FS_TEST_CLUSTER` unset
(the kill switches). Only **both** equal to `1` enable this report's cluster mode.
Offline mode makes zero runner calls and keeps ac3 unverified/not-probed.
Reports are test artifacts and must never be committed.

Cluster contact is for the operator only, after the R3 second review and explicit
operator approval. Probe as the deployment identity: permissions describe only the
identity in the supplied kubeconfig, not a tenant or a different service account.
`KUBECONFIG` is required and uses the existing explicit list/merge validator. Every
kubectl invocation uses `Kubeconfigs::kubectl_flags`; there is no ambient config fallback.
An invalid list fails before any runner call. The process runner allows 30 seconds
per probe or create call and a separate, fresh 90 seconds for namespace cleanup
with --wait, matching the existing cluster harness. Earlier probe deadlines never
reduce the cleanup allowance. A child is killed when its call's deadline expires.
It uses no image, pod, guest or existing WAS-01 ac1/ac2 interface.
The existing separate ac1/ac2 cluster test retains its own image requirement.

`FS_TEST_NAMESPACE_MODE` must be unset or `create`. `shared` is refused before
any call, even if `FS_TEST_NAMESPACE` names a namespace. This report does not implement
shared mode and never falls back to it if creation is denied. Its error names
`FS_TEST_NAMESPACE_MODE`. The generated name is `fs-test-was01-<run>`, a DNS label
of at most 63 characters, using the existing Namespace type and namespace_name.

The exact command allow-list is: get --raw /version; create namespace <this-run>;
delete namespace <this-run> --wait; and auth can-i <get|create|update|delete>
<deployments.apps|services|leases.coordination.k8s.io> -n <this-run>.
Any extra argument or different form is refused. No resource is created inside the
namespace, no permissions are granted, and no cluster-scoped resource is read.
This report is an exception to the root README's test_namespace(suite) preflight:
that preflight's unnamespaced command is outside this report's allow-list.
Its exact create command also omits the restricted-enforcement namespace label;
the report creates no pods or namespaced workloads.
The only cluster-scoped write is this harness identity creating its own namespace.

Ownership begins only when create succeeds. Creation failures, including AlreadyExists,
never trigger deletion. After success, cleanup deletes exactly that namespace with
--wait, including on later failure or panic; failed cleanup returns an error.
Failures identify the namespace and report path. A cleanup failure during panic
is logged with those same details so the operator can locate an orphan.
SIGKILL, machine failure, or an ambiguous create timeout can leave an orphan. An operator
must inspect and manually clean up orphaned namespaces; later runs never delete them.

## Dependency guard

The model is std-only. The guard pins dependency tables in the workspace and worker
manifests and Cargo.lock package names to base `b5e7330`, plus the WAS-01 #277
worker-only Wasmtime `call-hook` feature. The feature selects the configured
guest-to-host byte budget at `ReturningFromWasm`, before standard component
lifting allocates a result or error message. Hooks restore the existing import
budget when entering guest code or a host import. This changes the compiled
Wasmtime surface and is part of the R3 second review and operator approval;
it adds no packages, changes no versions and leaves Cargo.lock unchanged.
The #485 administrator decision (2026-12-17) additionally approves the exact
OpenTelemetry API/SDK 0.31.0 trace-only inputs and their locked transitive
packages. The dependency inventory includes this reviewed addition; no external
exporter is enabled. Issue #568 additionally enables Wasmtime's
`parallel-compilation` feature, pins the worker's direct `rayon = "=1.12.0"`
dependency for its explicitly sized compile pool, and adds exactly `rayon`, `rayon-core`,
`crossbeam-deque`, `crossbeam-epoch` and `crossbeam-utils` to the locked package
inventory. Issue #572 moves the exact engine pin to 48.0.12 and regenerates the
inventory from its lockfile: the engine adds wasmparser/wasm-encoder 0.254.2
alongside the independent validation 0.258.3 copies. Rayon remains 1.12.0 and all
features remain exact. Existing dependency tables are intentional. Any other changed entry or added lock
package requires an explicit review and guard update; the evidence report adds no
dependencies. Fixture tests check that
an added dependency or [[package]] is rejected.

## OpenShift 4.20 operator qualification (#338)

The separate `worker/qualification/was-01/openshift.py` path extends the pinned
ac1/ac2 fixture without the bootstrap identity or a caller-selected UID. Run with
an explicit operator-provided namespace and the namespace deployment identity's
kubeconfig (never an admin kubeconfig). The existing namespace is the boundary:
this path never creates or deletes a namespace, RBAC, SCC, or RuntimeClass.
It creates only a uniquely named, run-labelled Deployment and deletes it after
checking ownership, including on probe failure. The pod service account must
already exist; it receives no token mount or new grants. No image build or native
fallback is attempted. R3 second review and operator approval remain required.

```sh
python3 worker/qualification/was-01/openshift.py \
  --namespace "$FS_TEST_NAMESPACE" --service-account default \
  --image "$FS_TEST_WAS01_IMAGE" --report /tmp/was01-openshift.json
python3 -m unittest discover -s worker/qualification/was-01 -p 'test_*.py'
```

The image must be the trusted qualification Containerfile build pinned by digest.
The versioned JSON report contains the fixture pins, exact Kubernetes gitVersion,
namespaced can-i results, and pass/fail/unverified probe results. Kubernetes is
queried directly, never derived from CRI-O. ClusterVersion is read only; when
forbidden or unavailable, `--operator-openshift-version 4.20.N` records the exact
operator-reported patch with its provenance. This assertion does not substitute
for pod evidence: the admitted pod must carry `openshift.io/scc=restricted-v2`,
and its effective runner UID must match the admitted UID within the namespace's
`openshift.io/sa.scc.uid-range`. No UID override is supplied. The harness also
checks read-only root and emptyDir /tmp against the admitted pod and runner logs.
Compile, executable-memory load, guest execution and both interruption mechanisms
come from the existing embedded Wasmtime runner. Missing access, missing image,
or missing namespace UID range leaves runtime probes unverified. A failed
admission or runtime probe is recorded without retrying with elevated permissions.
Exit zero means no failure was observed; it does not mean all probes passed.
Reports are operator artifacts; do not commit raw cluster output or credentials.
