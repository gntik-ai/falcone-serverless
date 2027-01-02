# OCI reference adapters

These examples implement ctr-oci-function-contract v1. They do not enable OCI,
register catalog entries, or route Wasm workloads. Superadmin authorization and
catalog registration are separate operator actions (ADR 0010).

Java tenants implement `Adapter.Handler.handle`; .NET tenants implement
`IHandler.Handle`. Params/results are JSON values. Context exposes only the opaque
handle, invocation ID, deadline and a bounded log collector. Use the collector
for invocation logs; exceptions produce a generic error, without exception text.
No adapter reads credentials or interprets handles as identities.

The examples reproduce the Wasm fixtures: json-transform increments `count`
while retaining `name`, text-regex extracts digit runs from `text`, and
hash-sha256 hashes a string (also accepting `{ "data": "falcone" }`).
They additionally accept item aggregation and explicit regex patterns; other
params are echoed. Build-stage self-tests compare
all three outputs with the .NET Wasm profile's exact fixtures, and cover malformed
JSON, params boundaries, truncation and missing PORT. No external Java libraries
or NuGet packages are used.

## Operator qualification

Run from the repository root, outside the offline maker sandbox. First build the
examples (including their dependency-free unit tests):

```sh
FS_OCI_ADAPTER_CONFORMANCE=1 sh oci-adapters/build.sh
```

`OCI_ENGINE` defaults to podman. Mirror/publish these images through the operator's
release process and record their digests. Build a compatible static Linux
`oci-function-conformance` binary and place it at
`oci-adapters/operator/oci-function-conformance` (ignored by Git). Build the
operator-only qualification target for each language from the same sources; it adds only the tester to the pinned runtime stage:

```sh
podman build --target qualification -f oci-adapters/java/Containerfile \
  -t mirror/java-qualification:operator-run .
# Repeat for .NET, then publish the qualification images and record their digests.
```

Only operator-controlled examples are tested. The qualification target contains
the tester; `--target runtime` builds the reference example without it. Run the
tester in process mode in restricted pods on the shared cluster:

```sh
FS_OCI_ADAPTER_CONFORMANCE=1 FS_TEST_CLUSTER=1 \
FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
OCI_JAVA_QUALIFICATION_IMAGE=mirror/java-qualification@sha256:ACTUAL_DIGEST \
OCI_DOTNET_QUALIFICATION_IMAGE=mirror/dotnet-qualification@sha256:ACTUAL_DIGEST \
OCI_ARTIFACT_ID=operator-artifact-id \
cargo test --locked -p falcone-serverless-worker --test oci_adapters \
  operator_cluster_conformance -- --ignored --nocapture
```

Supply real 64-character digests. The default namespace mode is `create`: preflight
must prove namespace creation is authorized before any mutation; otherwise it
fails naming the `shared` switch. Shared mode creates only per-run pods and never
changes the namespace. Cleanup checks the run label before deleting an object,
on success and failure. No runtime tests run on the maker host. Pods have a
non-root UID, RuntimeDefault seccomp, no capabilities, no privilege escalation,
a read-only root and only /tmp writable. The adapter alone cannot enforce the
filesystem boundary; the restricted pod does. The tester starts candidates with
only PORT, HOME and TMPDIR; adapters do not depend on image environment variables
for conformance. .NET uses the shared framework, not the SDK at runtime.

Reports and SHA256 files, observed image IDs, qualification image digests and the
operator artifact ID go under `oci-adapters/reports/<run>` (override
OCI_REPORT_DIR). Attach these and the published **example** image digests to issue
#318. No conformance evidence is claimed until this operator step passes. Default
workspace tests neither build nor pull images. Harness tests run without a cluster:
`python3 -m unittest discover -s oci-adapters -p 'test_*.py'`.

`proposed-bases.json` wraps each schema-valid draft catalog entry with upstream
version and license metadata (the catalog schema has no license property).
IDs are proposal IDs, not registration receipts. Verification record IDs are
placeholders to replace during registration; no signature verification is claimed.
Temurin's GPL classpath exception and .NET's MIT license describe the runtimes;
operators must retain upstream distribution notices for bundled components.

## Python and Node reference bases (RC 3, issue #573)

Python and Node use standard-library HTTP adapters. Python accepts `def main(params)`
(or a named function selected by the second adapter argument), or `class Handler`
with `handle(bytes) -> bytes`. Node accepts a named `export function main(params)`
(or another name selected by the second adapter argument), or `export default`,
synchronous or async. The first adapter argument is the source file. Function
interfaces strip only top-level `__ow_*` names; Python's bytes interface preserves
those names. Print, standard logging and console output belong to the invocation's
`logs` (Node captures `log`, `info`, `debug`, `warn`, `error`, `dir`, and direct
stdout/stderr writes). Exceptions return only `error` / `handler failed`; their type and message,
without a stack and cut to 2,000 characters, go to those logs. The shim must forward
these logs only to the Function's log, never to the caller. No Falcone helpers are
provided by these adapters (piece 7).

The runtime examples implement json-transform, text-regex and hash-sha256 using
ordinary function source and the JavaScript Wasm workload inputs and expected
outputs. Python uses its standard-library SHA-256; Node uses its standard-library
crypto. No third-party package is installed in runtime or qualification.

Pins supplied by the administrator, read from the registry on **2 January 2027
(UTC)** and equal to docker-library/repo-info:

| Runtime tag | Version | Pinned index reference | Support through |
| --- | --- | --- | --- |
| python:3.14-slim-trixie | 3.14.11 | `python@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0` | 31 October 2030 |
| node:26-trixie-slim | 26.15.1 | `node@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e` | 30 April 2029 (Node.js 26 LTS) |

Python 3.14 matches the Wasm profile; Node.js 26 matches the JavaScript builder.
The draft records contain placeholder verification IDs, enable nothing and do not
claim intake, signature, provenance or audit completion. Related work remains in
#398 (starter, assembly, manifest/catalog refusal and CI gate) and #327 (resolution,
intake, signature/provenance and audit); neither issue is resolved by this piece.

Offline regressions need Python 3.12 or 3.14 and Node. Missing interpreters fail
explicitly. Run:

```sh
cargo test --locked -p falcone-serverless-worker --test oci_adapters
```

These repository-authored process tests are the exception to the preceding
maker-host runtime statement; real image conformance remains operator-only.
For local image qualification outside the sandbox, build each qualification target
with the supplied tester, then run in a read-only container with numeric UID and
only /tmp writable, for example:

```sh
FS_OCI_ADAPTER_CONFORMANCE=1 sh oci-adapters/build.sh
podman build --target qualification -f oci-adapters/python/Containerfile -t python-qualification .
podman build --target qualification -f oci-adapters/node/Containerfile -t node-qualification .
podman run --rm --read-only --tmpfs /tmp --user 10001:10001 -e PORT=18080 \
  --entrypoint /conformance python-qualification process -- \
  /usr/local/bin/python3 -B /app/adapter.py /app/example.py
podman run --rm --read-only --tmpfs /tmp --user 10001:10001 -e PORT=18080 \
  --entrypoint /conformance node-qualification process -- \
  /usr/local/bin/node /app/adapter.mjs /app/example.mjs
```

For shared-cluster qualification, `conformance.sh` now includes all four languages.
Set `OCI_PYTHON_QUALIFICATION_IMAGE` and `OCI_NODE_QUALIFICATION_IMAGE` to their
published qualification digests alongside the existing Java/.NET variables.
`OCI_LANGUAGES='python node'` selects just this piece. The existing namespace,
ownership and cleanup rules apply. Local conformance is no proof of cluster
execution and enables nothing. Record image digests, sizes and report SHA-256 on
#573 after the operator run.

The separate `example` stages require linux/amd64 and add numpy 2.6.0 (the pinned
cp314 manylinux_2_27/manylinux_2_28 x86_64 wheel) or @node-rs/crc32 1.10.8. Python
uses `pip --require-hashes --only-binary :all:`; Node uses the handwritten two-package
lock with `npm ci --ignore-scripts`. The other twelve optional platform packages
intentionally have no lock entries. Build and run outside the sandbox:

```sh
podman build --platform linux/amd64 --target example -f oci-adapters/python/Containerfile -t python-numpy-example .
podman build --platform linux/amd64 --target example -f oci-adapters/node/Containerfile -t node-crc32-example .
podman run --rm --read-only --tmpfs /tmp --user 10001:10001 -e PORT=18080 \
  --name python-numpy-check python-numpy-example
# In the container's network namespace, POST /invoke with params [[1,2],[3,4]]:
# result must be [[7,10],[15,22]]. Use podman exec or a peer sharing
# its network namespace to send the request to the loopback-only listener.
# Repeat with node-crc32-example, params "123456789": result 3421780262.
```

No image was built in the sandbox. The numpy and Node package examples did not run
in the sandbox. Their fixed outputs remain operator verification steps. Rollback
is a revert; no image is published and no base is registered by this change.
