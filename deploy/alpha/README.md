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
JWKS HTTPS endpoint, artifact-store HTTPS endpoint, and the name of a ConfigMap
containing the **public** identity CA certificate as binary key `ca.der`.
The CA ConfigMap is provisioned separately by the operator. Endpoints can use
literal IPs (with matching TLS certificates), or normal DNS hostnames with
`jwks_endpoint_ip` / `artifact_store_endpoint_ip` parameters. DNS names are pinned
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
artifact-store IP/port, with no DNS, Falcone API, or arbitrary guest egress.
Kubernetes policies are additive: an existing broader policy can still grant
traffic. The operator must ensure namespace policy does not widen these grants;
shared-namespace dry run does not qualify effective traffic isolation.
Host capability HTTP allow-list is empty. No capability grants are supplied by
the installation: the worker's existing per-invocation capability checks and
fresh-instance execution remain in force. Jobs are not admitted by version 2.
The compiled cache has no eviction and is per-pod, not a trusted persistent or
shared native-code cache. Tenant precompiled artifacts remain rejected.

## Allowance and sizing evidence

`allowance-pin.json` records administrator allowance **58165de8**, revision **5**,
and the SHA-256 of the repository's exact owner matrix bytes. Rendering refuses
missing pins, changed matrix bytes, absent allowance, any profile other than
`python-wasi-v1`, missing/unknown/production installation scope, or alpha opt-out.
The worker's execution identifier is `python@1`, so the ConfigMap explicitly
sets `interactive_profiles = ["python@1"]`. General Python status stays disabled.
The allowance is compatibility-only, not source-build or security qualification.
Falcone must enforce its January allowance window and trusted admission policy;
installing an idle pool before January does not authorize an invocation.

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

The existing `cargo test --workspace --locked` runs `test_render.py` through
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

This run used the administrator-supplied digest image input, performed successful
server-side dry runs in `in-falcone-staging`, and reported readiness and
cross-namespace isolation as skipped. No production installation was attempted.

## Integration limits and rollback

The artifact directory is an empty, read-only guest-inaccessible mount. Artifact
population and artifact trust-root projection belong to **#515**; readiness
checks the directory, not artifact availability or authenticity. Until #515 is
configured, a ready pool does not establish successful function execution.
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

The operator-owned CA ConfigMap is not selected by this rollback.
