# Beta function builder (non-production)

This image is for the administrator and administrator-named testers on
**falcone-staging only**, under the 24 December 2026 beta exception. It does not
qualify source builds. The owner matrix remains `sourceBuilds=false` and
`securityQualified=false`; #353 remains open. Nothing in Falcone or the charts
is enabled by this change. OCI execution mode is unrelated to this builder.

One fresh container builds one source module, offline, without a token or
Kubernetes access:

```
build --language python --in /in --out /out
```

`/in/source.py` is UTF-8 Python (maximum 1 MiB). `/in/request.json` is at most
64 KiB, for example:

```json
{"version":1,"language":"python","entrypoint":"main","sourceDigest":"sha256:<SHA-256 of exact source.py bytes>"}
```

`entrypoint` defaults to `main`. Define `def main(params): return <JSON value>`
or a different named function. A `class Handler` with `handle(self, params:
bytes) -> bytes` also works. Only the standard library bundled in the pinned
compiler is available; native extensions and third-party packages are unsupported.
The host parses Python syntax but never imports user source. Initialization runs
in componentize-py's embedded WASI Python. Only the copied app directory and
compiler-created standard-library/helper directories are preopened; the app's
source and generated bindings are made read-only before initialization.

The generated wrapper decodes the JSON bytes, removes top-level `__ow_*` fields
for the ordinary function interface, calls it, and serializes JSON (including
scalar values). The worker compatibility request type preserves those reserved
fields; it does not strip them. The bytes-based Handler interface receives its
original bytes. `print()` to Python stdout/stderr is discarded before importing
source, including at invocation time, because the final WASI stubs trap on I/O.
Explicit low-level I/O is unsupported. Exceptions during a call become WIT
`handler-error.failed` with the exception type and message, truncated to 2048
UTF-8 bytes. Import-time exceptions fail the build.

The approved sequence is bindings for `worker/wit/host.wit`'s `function` world,
componentization with `--stub-wasi`, then the unchanged `sample.wac` composition
that hides the extra initialization export. The shared `component_metadata.py`
checker is the same checker used by `check_sample.py`; the builder additionally
requires the complete owner import list, with no duplicates or missing imports.
Only the owner handler export is allowed.

Success writes `component.wasm` (at most 18 MiB, the deployment validator's
rounded-up sample limit) and atomically publishes `result.json` with `version:1`,
`status:"succeeded"`, `artifactDigest`, `componentSize`, `sourceDigest`, `build`
and `manifest`. Expected source failures write `version:1`, `status:"failed"`,
`code`, a fixed diagnostic `message`, and `line` for syntax errors, and exit 0.
Codes are `SOURCE_DIGEST_MISMATCH`, `SYNTAX_ERROR`, `ENTRYPOINT_NOT_FOUND`,
`IMPORT_NOT_AVAILABLE` (names the module), `UNSUPPORTED_IMPORTS`,
`COMPONENT_TOO_LARGE`, `BUILD_TIMEOUT` (one 300-second deadline across tools),
and `BUILD_FAILED`. Unexpected infrastructure errors exit nonzero. Diagnostics
never forward raw compiler stderr, paths, or environment contents. An old
component is removed before every build and after a rejected build.

## Separate upload container

```
upload --out /out --url https://upload.example.invalid/exact/build/result --token-file /upload/token --ca-file /upload/ca.pem
```

Only this container mounts the one-time token and CA. The token file contains
1–8192 printable ASCII bytes with no newline. Upload is one streaming multipart
POST with `Authorization: Bearer <token>` to the exact path and query supplied.
The `result.json` part is JSON; a successful result also includes the
`component.wasm` part. HTTP 2xx succeeds; redirects and other 3xx/4xx are refused
without following them. There are exactly three attempts for 5xx or connection
errors, with 1- and 2-second backoffs and a 30-second connection timeout. The
receiver must make retries idempotent for this one build/token.

All output is untrusted. Files must be regular files, never links, FIFOs or
directories; metadata is limited to 64 KiB. Components are size- and digest-checked
against the result. The uploader snapshots the bounded contents into its private
unnamed `/tmp` spool before sending a credential, then streams in 64-KiB chunks.
It never imports or executes output. It does not treat the result as an attestation;
Falcone must validate the component and bind it to its admitted source/build.

## Deployment integration boundary

Read on Falcone main: `apps/control-plane/functions-api/revisions/python-component.mjs`
and `apps/control-plane/revision-runtime-manifest.mjs`, 24 December 2026.
The builder emits the confirmed compiler/profile/toolchain/entrypoint/wrapper
fields, language profile, digest, imports, versions, budgets, configuration,
provenance and SBOM reference fields. The provenance digest covers canonical
`build` JSON; the SBOM reference identifies the pinned compiler requirements
lock, rather than claiming a complete per-function SBOM.

**Finding for gntik-ai/falcone:** `deployPythonComponent` currently requires four
nonempty scoped grants even for a pure handler, and accepts a base64 component
request rather than this multipart build-upload protocol. The builder input
contains no scope, grants or execution policy. The emitted manifest therefore
has empty grants and conservative proposed budgets. Falcone must supply its
reviewed policy and durable provenance/SBOM references before deployment; this
manifest is not directly deployable through that existing endpoint. This image
neither invents grants nor changes Falcone. A bytes Handler records the requested
entrypoint in wrapper evidence; Falcone must preserve the admitted entrypoint.
No deployment fields are unconfirmed, but that integration work remains outside
this repository.

## Job and confinement limits

[example-job.yaml](example-job.yaml) is a complete two-container Job and matching
NetworkPolicy. Supply an input ConfigMap with exactly `source.py` and
`request.json`, a separately provisioned upload Secret (for example via existing
OpenBao/External Secrets), and the main workflow's published image digest.
Replace the documentation IP and URL with the real upload address. The example
pins hostname resolution through `hostAliases` so no DNS egress is needed; its
certificate must match that hostname. Require a NetworkPolicy-enforcing CNI and
apply the policy before creating the Job. Ensure no other policy selecting the
pod widens its egress allowance (NetworkPolicy allowances are additive). Kubernetes policy restricts an IP and
port, not a URL path, and applies to the whole pod, not individual containers.

The containers use separate temporary volumes, a shared output emptyDir, no
service-account token, arbitrary numeric non-root UID, read-only root,
RuntimeDefault seccomp, dropped capabilities, CPU/memory/volume limits and a Job
deadline. The build container never mounts upload credentials. Do not mount host
paths, sockets, user home directories or extra credentials.

This is **not security-qualified build confinement**. It relies on the trusted
compiler's embedded WASI implementation and container/kernel isolation. It does
not protect against a compiler/runtime/kernel escape, malicious resource use up
to the limits, or a compromised trusted image. Metadata alone proves neither
source correspondence nor safety. Pods share network access to the upload IP;
NetworkPolicy cannot distinguish their containers. Keep general users and all
production source builds disabled. R3 second review and explicit operator approval
remain required before using this security-sensitive implementation.

## Build, test and publication

```
docker buildx build --platform linux/amd64 --load -f worker/function-builder/Dockerfile -t falcone-function-builder:test .
python3 -m unittest discover -s worker/function-builder -p 'test_*.py' -v
python3 worker/function-builder/qualify.py --image falcone-function-builder:test --out target/function-builder
FS_BUILDER_CASES="$PWD/target/function-builder" cargo test --locked -p falcone-serverless-worker --test function_builder_runtime -- --ignored --nocapture
```

The image regression suite uses `--network none`, read-only roots and one
container per source. It covers the reviewed JSON transform, plain functions,
printing, invocation errors, syntax/entrypoint/import mistakes, oversize output,
digest mismatch, import-time exceptions, sockets, `/proc/1/environ`, attempted
writes outside the app and source replacement, and an actual 300-second loop.
The unit tests reject unauthorized component metadata; a source cannot legitimately
introduce a new WIT import through the fixed-world pipeline. A compromised tool's
metadata is still rejected. Upload tests use a real local TLS server; private
keys and synthetic tokens stay in memory.

Do not promise reproducible component digests: the pinned componentize-py uses
Wasmtime's default random source during initialization, including CPython's
randomized hash seed, and snapshots interpreter memory. `SOURCE_DATE_EPOCH`
does not control that randomness. The suite builds the same source twice and
retains both hashes in `repeatability.json`; occasional equality does not prove
determinism. Source digests always hash the exact input bytes.

The pinned base compiler layers are retained unchanged. wac 0.12.0 and wasm-tools
1.240.0 release assets are verified against their upstream SHA-256 digests in
`install_tools.py`; no new Python packages are installed. The workflow tests an
OCI archive, then only on main publishes that exact archive to
`ghcr.io/gntik-ai/falcone-function-builder:sha-<commit>` with preserved digests.
A separate credential-free step anonymously pulls all layers by digest. A new
GHCR package must be made public by the operator; the check fails until anonymous
pulls are possible. Record
the published reference and evidence artifact from the main run after merge;
publication cannot be claimed from a branch run. Rollback is a revert; no consumer
is configured here.

For shared-cluster builder qualification with the published image (explicit gate;
no cluster calls when unset):

```
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  python3 worker/function-builder/qualify.py --backend cluster --image ghcr.io/gntik-ai/falcone-function-builder@sha256:ACTUAL_DIGEST --out target/function-builder-cluster
```

This harness creates only fresh `fs-test-*` Pods, ConfigMaps and deny-all
NetworkPolicies with a unique `falcone.test/run` label. It checks ownership before
cleanup, including on failure. In this sandbox namespace creation is not authorized;
`create` mode fails before any mutation and names the shared-mode switch.

[verification.json](evidence/verification.json) records the staging prototype and
worker engine checks, with their limits. Main workflow artifacts provide the
assembled-image and publication evidence after merge.
