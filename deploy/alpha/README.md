# Python worker pool — NON-PRODUCTION ALPHA ONLY

No production, security-qualification, or OpenShift-qualification claim.
This is the temporary plain-manifest installation path for #506; charts take it
over after alpha. There is one fixed replica, one concurrent invocation, and
**exactly one tenant and workspace per pool** (#508). The administrator corrected
#506's original suggestion of sharing one pool across alpha tenants. No
controller, pool-status projection, autoscaler, or scale-to-zero is installed.

## Render and install

Python 3.11+ is required (stdlib only). Copy `parameters.example.json` to a local
installation parameter file and replace every `REPLACE` / example endpoint with
operator-provided policy. The namespace must already exist and be explicitly
non-production. The example deliberately cannot render as supplied. Never put
credentials or private keys in parameter files or ConfigMaps.

Required inputs include the worker **repository@sha256 digest without a tag**,
namespace, tenant, workspace, pool ID, dispatcher realm issuer/client, all seven
pairwise-distinct service audiences, dispatcher namespace and exact pod labels,
JWKS HTTPS endpoint, Falcone fetch HTTPS origin, and the name of a ConfigMap
containing the **public** identity CA certificate as binary key `ca.der`.
The CA ConfigMap is provisioned separately by the operator. Endpoints can use
literal IPs (with matching TLS certificates), or normal DNS hostnames with
`jwks_endpoint_ip` / `fetch_endpoint_ip` parameters. DNS names are pinned
to those operator-supplied IPs using pod `hostAliases`, preserving TLS hostname
verification without granting DNS egress. NetworkPolicy allows only that exact
IP and TCP port. The realm issuer retains its normal HTTPS realm URL. Endpoint
IP changes require re-rendering and reinstalling the pool policy.

```sh
python3 deploy/alpha/render.py /path/to/installation-parameters.json > /path/to/alpha.json
kubectl create --dry-run=server -f /path/to/alpha.json
kubectl create -f /path/to/alpha.json
kubectl -n YOUR_NAMESPACE rollout status deployment/YOUR_POOL_NAME
```

The output is a Kubernetes `List` in JSON (also valid YAML): ServiceAccount,
ConfigMap, Deployment, Service, NetworkPolicy. It creates no namespaces, RBAC,
Secrets or controller. The Service exposes only execution port 8080; configure
Falcone's alpha dispatcher with `http://NAME.NAMESPACE.svc:8080`. Dispatcher
requests still require mandatory signed service identity. Probe port 8081 is
separate, with `/startupz`, `/readyz` and `/livez`; dependency probe timeout is
5 seconds, greater than the single issuer's 2-second JWKS fetch timeout.

Every pod is non-root, drops all capabilities, uses RuntimeDefault seccomp, a
read-only root, no service-account token, and bounded writable emptyDirs. Ingress
requires **both** the configured dispatcher namespace and pod labels; unrelated
namespaces cannot reach the execution Service. Egress permits only the JWKS and
Falcone fetch IP/port, with no DNS or arbitrary guest egress.
Kubernetes policies are additive: an existing broader policy can still grant
traffic. The operator must ensure namespace policy does not widen these grants;
shared-namespace dry run does not qualify effective traffic isolation.
Host capability HTTP allow-list is empty. No capability grants are supplied by
the installation: the worker's existing per-invocation capability checks and
fresh-instance execution remain in force. Jobs are not admitted by version 2.
The artifact volume remains bounded to 64 MiB total; size the operator list to
fit all components and evidence, including download staging. There is no artifact
eviction. The compiled cache of this worker release has no eviction (later builds remove
unused entries, see `docs/contracts/worker-runtime-config.md`) and is per-pod, not a trusted
persistent or shared native-code cache. Tenant precompiled artifacts remain rejected.

## Component delivery (#515, R3)

Delivery is an **init container**, not an ongoing synchronization process. No
worker release is needed. The worker remains the administrator-supplied 0.2.1:
`docker.io/gntik/falcone-serverless-worker@sha256:6e2d3522518ba3509945b3e4bcadb8db2e1ab3d1a1acdaba4093bef60b62e9aa`.
The third-party fetcher is Docker Official Python **3.12-slim-bookworm**, linux/amd64:
`docker.io/library/python@sha256:1475c4f5b6bcb7d35e57661d6f5d7429ec4041275633c15f2b49350ac898276d`.
This reuses the already recorded [official base evidence](../../worker/qualification/python/base.json).
It needs only Python's standard library, carries no compiler or added packages,
and runs the projected `fetch.py`, with a numeric non-root UID, read-only root,
dropped capabilities, RuntimeDefault seccomp and CPU/memory limits. No image is
built or worker verification code changed. Both image parameters reject tags.

The administrator supplies these additional installation parameters:

- `fetch_endpoint`: Falcone's HTTPS **origin**, without a path, query, user info
  or fragment; `fetch_endpoint_ip` pins a DNS name through hostAliases.
- `fetch_credential_secret`: an existing, workspace-scoped worker service-account
  Bearer token Secret, with key `token`. It is mounted read-only **only into the
  fetcher**. The script reads it in memory and never logs or copies it into an
  artifact, config, environment variable, command argument, or temporary file.
- `component_list_configmap`: an operator-owned ConfigMap with key
  `components.json`, containing entries such as
  `[{"action_id":"FUNCTION_ID","digest":"sha256:64_LOWERCASE_HEX_DIGITS"}]`.
  Function IDs are required by the scoped fetch contract; there is no listing API.
- `artifact_trust_roots`: `{"kind":"configMap","name":"PUBLIC_ROOTS_NAME"}` or
  `{"kind":"secret","name":"ROOTS_SECRET_NAME"}`. Keys are `<key_id>.json`,
  projected read-only into the worker at `/etc/falcone/artifact-trust-roots`.
  A roots Secret must contain public material only and must be distinct from the
  fetch credential Secret (the renderer rejects reuse). Each closed JSON object
  is `{"public_key":[32 public Ed25519 byte values],
  "builder":"FALCONE_SIGNING_BUILDER"}`. No key is created by the manifests.
  The projection is optional so missing roots let the pool start and fail closed.
- Optional `fetch_ca_configmap`, with public CA bundle key `ca.pem`, for a private
  Falcone HTTPS issuer. Without it, the image's system CA bundle is used. This is
  separate from the worker identity CA (`ca.der`), which authenticates JWKS.

The contract comes from merged Falcone [PR #2208](https://github.com/gntik-ai/falcone/pull/2208)
(`c141dac`) and [PR #2210](https://github.com/gntik-ai/falcone/pull/2210)
(`48357bc`). The fetcher GETs
`/v1/platform/functions/{actionId}/components/sha256:<hex>` and the same path
with `.signature.json` appended, using the same scoped Bearer identity. TLS
verification stays enabled; proxies and redirects are unsupported, so the
credential cannot be redirected to another origin. There are no storage-bucket
credentials or presigned URLs in this path.

The component is streamed into a bounded temporary file in the artifact volume
and checked against its requested SHA256 before publication. The signature is
bounded to the worker's 16 KiB evidence ceiling. Both responses must supply the
Content-Length emitted by Falcone; lengthless and chunked responses are refused
so a truncated evidence transfer cannot be published as complete. After both downloads complete,
write-then-rename publishes `<hex>.signature.json` and `<hex>.wasm`; no worker
runs until init finishes. Failures remove the pair and staging files and print
only a fixed diagnostic; init completes so a failed fetch cannot authorize a
component or prevent an otherwise configured pool from starting. Catchable
termination cleans staging too. Every init attempt first resets its exclusive
artifact volume, so retries discard uncatchable-kill leftovers and rebuild exactly
the current operator list before the worker starts. Detached signature,
provenance and trust verification remain exclusively the worker's responsibility.

For a revision deployed after pod start, add its function ID and digest to the
operator ConfigMap, then **restart the pool Deployment**. ConfigMap projection
alone does not rerun init. Token rotation likewise takes effect on the next init.
A fetch failure is retried by restarting the pool after correcting its cause.
Falcone documents an alpha limit: two revisions with identical component bytes
in the same pool share one digest-addressed signature slot. The signature binds
one revision; this manifest does not bypass that restriction.

Observed worker codes in the directory-layout regression: valid signed component
with its root executes successfully (HTTP 200); missing root is HTTP 422,
`artifact_signature_invalid`; absent component after failed fetch is HTTP 500,
`execution_failed` with reason `artifact_unavailable` (the artifact read precedes
signature verification). This last code is the existing behavior, rather than
`artifact_signature_invalid` assumed in the issue. No verification code changed.

## Allowance and sizing evidence

`allowance-pin.json` records administrator allowance **58165de8**, revision **10**,
and the SHA-256 of the repository's exact owner matrix bytes. Rendering refuses
missing pins, changed matrix bytes, absent allowance, any profile other than
`python-wasi-v1`, missing/unknown/production installation scope, or alpha opt-out.
The worker's execution identifier is `python@1`, so the ConfigMap explicitly
sets `interactive_profiles = ["python@1"]`. General Python status stays disabled.
The allowance is compatibility-only, not source-build or security qualification.
The administrator’s 23 December 2026 decision (#521) advances the non-production
Python alpha start to that day (owner revision 7). Revision 8 (#524) only adds the
JavaScript build allowance; the Python allowance and this rendering are unchanged, and
the worker config still admits only `python@1`. Revision 9 (#531) adds the Go build
allowance and refreshes the shared JavaScript recipe digests; Python admission and
this renderer remain unchanged apart from the owner revision and hash pin. Revision 15
(#550) adds the source secret helper's imports; the pin stays the administrator's to update, so
the default renderer refuses this matrix until then.
Falcone must enforce its allowance window (2026-12-23 through 2027-01-31 UTC) and trusted admission policy;
installing an idle pool before the window does not authorize an invocation.

`sizing.json` identifies the revision-5 json-transform component:
`sha256:f63d6873ef71b0759698011967748a3fd57bb4ca19db29fd76ec5e3e64139d1f`,
18,361,759 bytes, componentize-py 0.25.1 / embedded CPython 3.14.0.
The authorized rebuild in this run produced wrapped digest
`sha256:e86a11efeaa4aa2f79bd0aad294dccda012d8c7b276e36a5a63b224fe929f85d`,
18,386,495 bytes, **not** the required digest. Per the administrator's rule, no
sizing measurement was performed on the different bytes. The memory request and
limit are therefore the explicitly authorized **1 GiB floor**, and cache size
is the **1 GiB floor**, both marked **not measured** in the evidence and rendered
annotations. They are not a capacity claim. Replace them only after measuring
the exact pinned component: memory = 1.5 times peak, rounded up to 256 MiB and at
least 1 GiB, request = limit; cache = twice compiled size, at least 1 GiB.
Measure one compile plus execution and the configured concurrent executions
(concurrency is one here); record compile time and the peak measurement method.
The rebuild used the pinned complete compiler in a restricted per-run pod,
original WIT/handler/sample paths and commands from the
[revision-5 procedure](../../worker/qualification/python/README.md#approved-handler-only-wrapper-fourth-pod),
then wac 0.12.0 with the unchanged `sample.wac`. The build pod was deleted.

## Checks and visible skips

The existing `cargo test --workspace --locked` runs hermetic match, mismatch,
refused, unreachable and interrupted fetch tests with a local HTTP stand-in,
and `test_render.py` through
`worker/tests/alpha_manifests.rs`, including parsing the generated TOML with the
actual worker binary. It needs no cluster and adds no CI workflow/dependency.

```sh
python3 deploy/alpha/test_render.py
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  FS_TEST_WORKER_IMAGE=REPOSITORY@sha256:DIGEST \
  FS_ALPHA_TEST_RUN=YOUR_RUN_UUID \
  python3 deploy/alpha/install_test.py
```

The opt-in test defaults to `FS_TEST_NAMESPACE_MODE=create`: it checks namespace
creation permission **before mutation**, creates a dedicated restricted
`fs-test-*` namespace, and cleans it up. In `shared` mode it never creates or
deletes a namespace and uses only per-run names and `falcone.test/run` labels.
It uses `create`, never apply/update/patch, and checks ownership before deletion.
Server-side dry runs include a Pod, because Deployment dry run alone does not
exercise Pod admission. Shared-namespace checks do not relabel the namespace or
claim that its Pod Security admission policy was inspected or changed.

To test readiness as well, set `FS_ALPHA_PARAMETERS` to real installation
parameters with a reachable JWKS and preprovisioned **public** CA ConfigMap.
The test overrides namespace/name/run labels, installs only its own objects,
waits for rollout, checks `/readyz` using API port-forward, and deletes its
objects even after failure. Without that identity configuration readiness is
reported **SKIP**, not PASS. Without `FS_TEST_CLUSTER=1` it makes no cluster call.
Exit **77** means skipped checks; never count that as passing qualification.
In create mode, the readiness test also uses restricted clients to verify that
the dispatcher peer can connect and the same labels in a second dedicated
`fs-test-*` namespace cannot connect. Both client pods and the second namespace
are run-labelled and deleted. Cross-namespace traffic testing is a visible skip
in shared mode when only the shared test namespace is authorized. It is not
established by the policy's structural render tests.

To qualify the actual fetcher and worker in restricted pods with a run-local
HTTPS stand-in, run:

```sh
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  FS_ALPHA_TEST_RUN=YOUR_RUN_UUID \
  cargo test --locked --test execute_api_local alpha_fetcher_layout -- --nocapture
```

This generates artifact signing and JWKS keys only in memory. The public signed
fixture and JWKS are passed to the install test; the authorization token goes
through stdin, never a file. The stand-in generates throwaway TLS keys in memory and loads the TLS key
through an anonymous pipe; openssl receives keys only over stdin. Only public
certificates and a public CSR are written, and only the public CA is projected.
A run-owned dummy credential Secret, public root ConfigMap, component list,
stand-in and three pool variants are created and cleaned up with ownership checks.
The test verifies real signed execution, missing trust roots and failed fetches.
The worker and fetcher images are digest-pinned; no build occurs in the cluster.
Without the gate, the Rust test prints an explicit cluster SKIP. Without a signed
fixture, direct `install_test.py` reports signed-fetch qualification as SKIP.
Readiness without reachable JWKS and cross-namespace testing without authorization
remain visible skips, and exit 77 is never counted as a complete qualification pass.

Recorded on 2026-12-19 in `in-falcone-staging`, run
`41cd4288-628f-44f7-b107-121360090b15`: server-side object/Pod dry runs passed;
all three pools became ready; signed execution returned HTTP 200; no-root
execution returned HTTP 422 `artifact_signature_invalid`; failed-fetch execution
returned HTTP 500 `execution_failed`, reason `artifact_unavailable`.
Cross-namespace isolation was explicitly skipped (only this namespace is
permitted), so this is not a full isolation qualification. All run-labelled
Deployments, ReplicaSets, Pods, Services, ServiceAccounts, NetworkPolicies,
ConfigMaps and Secrets were confirmed absent after cleanup. The signed fixture
is a small synthetic Wasm component: this proves delivery and verification wiring,
not execution or sizing of the measured Python component or #505's end-to-end path.

## Integration limits and rollback

The artifact directory is a pod-local emptyDir, writable only by the init
container and mounted read-only in the worker. Readiness checks the directory,
not artifact availability or authenticity; successful readiness alone does not
establish successful function execution.
The existing worker's first-load compile CPU limit is 120 seconds; revision-5
Python evidence needed a 360-second test budget. This manifest does not raise or
bypass that bound, so cold Python invocation remains unproven with this image.

**Finding for gntik-ai/falcone:** supply the Keycloak client/policy and trusted
single-tenant/workspace admission, honor the allowance window, and configure the
alpha Service address. Evidence: mandatory dispatcher policy is required by
worker `serve`, and placeholders here cannot establish authorized dispatch.
Falcone end-to-end dispatch verification remains an operator post-install step.
**Handoff for gntik-ai/falcone-charts:** adopt this scoped manifest projection
after alpha; this change adds no chart or silent platform workaround.
Security-sensitive egress and tenant isolation still require the second reviewer
and explicit operator approval under Hermes R3 before merge/installation.

For rollback, turn Falcone's alpha switch off and return invokes to Knative
**first**, then delete only the pool's labelled objects:

```sh
kubectl -n YOUR_NAMESPACE delete deployment,service,serviceaccount,networkpolicy,configmap \
  -l falcone.dev/alpha=YOUR_POOL_NAME
```

The operator-owned identity/fetch CA, component list, fetch credential Secret and
artifact trust roots are not selected by this rollback. The operator removes the
fetch credential and roots separately after disabling alpha. Reverting #515
returns to #506 manifests, which start with an empty artifact directory and refuse
execution for missing files and roots. R3 still requires independent review and
explicit operator approval before merge; staging installation remains the operator's.

## Python execution API proof (#505)

This opt-in proof extends the same installed-manifest harness, with token checking
on and a real digest-pinned worker. It never builds a component or changes profile
status. The administrator's revision-5 json-transform pin replaces hash-sha256;
its default input and expected output come from the Python qualification owner
record. Save public operator metadata as JSON (no credentials):

```json
{
  "artifact_id": "OPERATOR_ARTIFACT_ID",
  "sha256": "sha256:f63d6873ef71b0759698011967748a3fd57bb4ca19db29fd76ec5e3e64139d1f",
  "component_path": "/operator/supplied/component.wasm"
}
```

The path must contain the operator's built bytes; the proof checks their digest
before installing anything. For another operator workload, additionally supply
`input`, `expected` (the complete v1 handler result, including `statusCode`), and
`raise_input` (input that makes that same Python handler raise). The pinned
sample defaults to the documented two-item input, result
`{"statusCode":200,"body":{"count":2,"names":["a","b"],"total":5}}`, and
`{}` for its missing-items exception. No synthetic guest substitutes for Python.

```sh
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  FS_ALPHA_TEST_RUN=YOUR_AUTHORIZED_RUN_UUID \
  FS_ALPHA_PYTHON_ARTIFACT=/operator/public-artifact-metadata.json \
  FS_ALPHA_PROOF_OUTPUT=target/alpha-python-proof.json \
  cargo test --locked --test execute_api_local alpha_python_execution_proof -- --nocapture
```

Use shared mode only with the administrator's install-test allowance. All created
objects use per-run names and labels and the existing ownership-checked cleanup.
The stand-in receives public signed bytes through API exec instead of a ConfigMap
(the Python component exceeds the ConfigMap limit). Artifact and dispatcher
signing keys remain in memory. Delivery uses the real signed-fetch init container.
The test rejects an invalid dispatcher token, checks both successful envelopes
and their runtime identities, checks `execution_failed` (reason `handler_failed` or a Python exception
reported as `guest_trapped`) and
`timeout/deadline_exceeded`, and executes successfully after each failure. The
1 ms deadline case uses the warmed Python component; the first compilation has
an operator-test budget of 600 seconds, subject to the worker's existing compile
limits. The second request has a 30-second execution/HTTP deadline. Both timings
and response envelopes are saved with the worker image, artifact ID, digest and
run ID. A separate pool requests an incorrect digest while the stand-in serves
the original bytes: the fetcher must refuse publication and execution must report
`execution_failed/artifact_unavailable`.

Exit 77 from the Python harness means skipped qualification; Cargo permits that
exit so the workspace suite remains usable without the operator artifact. Its
`ok` test-runner line **does not establish live qualification**: inspect the
explicit SKIP messages and saved report. With no artifact metadata, the harness
still attempts cluster server-side object/Pod dry runs, then records execution,
timings, failure/recovery, wrong-digest and readiness checks as SKIPPED. Without
the cluster gate it prints SKIP and makes no cluster calls. Cross-namespace
isolation always remains a visible skip in shared mode.

Administrator handoff: no artifact ID exists for the pinned component as of this
run, so no successful Python execution or timing is claimed. Supplying that
artifact is required for the pre-staging proof; rebuilding different bytes does
not satisfy it. This is not a Falcone workaround or a security/egress qualification.

Run `07bed8f9-9383-444f-9de4-9a39fdf103a1` on 2026-12-19 reached the
cluster API in the authorized shared namespace and passed the server-side
manifest and restricted Pod dry runs. No objects were persisted. The operator
artifact was unavailable, so execution, readiness, both timings, failures,
recovery and wrong-digest checks were explicitly SKIPPED, with a saved report at
`target/alpha-python-proof.json`. This run is not successful Python qualification.

Issue #549 introduced matrix revision 13 and issue #555 refreshed it as revision 14; issue #550 publishes revision 15. Administrator approval changes only
`allowance-pin.json`: set `matrix_version` and `matrix_sha256` to the approved
revision and final matrix digest. The renderer compares both against the pin.
No deployment or pin approval is performed by this change.
