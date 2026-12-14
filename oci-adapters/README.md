# Java and .NET OCI reference adapters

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
