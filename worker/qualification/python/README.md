# January Python compiler proposal — non-production, not security-qualified

Owner decision: administrator, 18 December 2026, issue #503. The administrator
amended the window on 23 December 2026 (#521): 23 December 2026 through
31 January 2027 (UTC), published as owner revision 7. General Python status and
source builds remain disabled. Issue #507
commits the administrator-approved base and wheel lock and adds the main-only
publisher. The published compiler was retrieved in the authorized #510 build pod.
Owner revision 5 pins the complete compiler and measured wrapped sample after
successful worker-engine execution of json-transform. Evidence is strictly
non-production-compatibility-only: Python stays disabled, securityQualified=false
and sourceBuilds=false. Revision 7 changes only the window start and matrix revision. R3 second review
and administrator approval remain required for merge.

The exact proposed toolchain is componentize-py **0.25.1**, embedding CPython
**3.14.0**, not a replacement release. Upstream verification:

- [v0.25.1 project metadata](https://github.com/bytecodealliance/componentize-py/blob/v0.25.1/pyproject.toml)
- [v0.25.1 build.rs](https://github.com/bytecodealliance/componentize-py/blob/v0.25.1/build.rs)
  identifies `v3.14.0-wasi-sdk-30` and the embedded `libpython3.14.so`.

The compiler's host Python version is distinct from embedded guest CPython.
Target architecture is linux/amd64. The approved profile is python-wasi-v1,
Historical measurement: WASI 0.2.0, Wasmtime 49.0.5; its exact Falcone imports are in owner matrix v7,
with export `falcone:host/handler@0.2.0#handle`. No other imports are authorized
by this allowance. If actual componentize-py output requires additional WASI
interfaces, refuse preflight and seek a new reviewed owner revision; do not
silently expand the ceiling or link new host APIs.

## Repository-owned publication inputs

`base.json` records the official `python:3.12-slim-bookworm` tag, index digest,
linux/amd64 manifest digest and UTC read date. The administrator supplied these
from the immutable docker-library/repo-info commit and URL recorded in that file;
Docker Hub was unreachable in the delivery sandbox. CI pulls the pinned manifest
from Docker Hub and checks the architecture before building.

`requirements.lock` contains componentize-py 0.25.1's linux x86_64 ABI3 wheel.
It has no transitive dependencies. The committed lock SHA-256 is
`2441299ba8507125a5ec3aabb7ea5364e9c576b6b5013278c01c399d9e90537e`.
The resolution was performed on Linux x86_64 with Python 3.12 using exactly:

```sh
python3 -m pip install --dry-run --ignore-installed --only-binary=:all: --no-cache-dir --index-url https://pypi.org/simple --report pip-report.json componentize-py==0.25.1
```

The helper extracts each resolved wheel's normalized name, exact version and
SHA-256 from that report, sorts the lines and validates the result. To repeat
both resolution and extraction with the same command used in CI:

```sh
python3 worker/qualification/python/compiler_inputs.py regenerate requirements.regenerated
cmp worker/qualification/python/requirements.lock requirements.regenerated
```

Run this on Linux x86_64 Python 3.12 (CI uses the pinned base). CI additionally
runs `python -m pip download --only-binary=:all: --require-hashes -r requirements.lock -d /tmp/wheels`
in that base to verify all wheel hashes and the dependency closure. A changed
PyPI resolution fails the comparison; updating the lock requires review.

## Publisher and evidence

`.github/workflows/python-alpha-compiler.yml` runs for main pushes touching
these inputs/helpers or the workflow, and manual dispatch on main only. It uses
only the repository GITHUB_TOKEN with contents:read and packages:write. All
Actions are commit-pinned. Publication runs in Actions, never the delivery
sandbox; Docker/Buildx, Skopeo, PyPI and registry network access are required.

The publisher builds linux/amd64 twice with separate fresh docker-container
builders, no cache imports and `--no-cache`. It disables attestations, sets
SOURCE_DATE_EPOCH=0, rewrites output timestamps and disables Python bytecode
compilation. Each OCI archive is verified against its blob hashes; architecture
and the repository source label are checked. Manifest, config and every layer
digest must match before the first push. Skopeo copies that exact OCI archive
with digest preservation to
`ghcr.io/gntik-ai/falcone-python-alpha-compiler:sha-<recipe-commit>`.

A separate workflow step, without the token environment, then copies every blob
using an explicitly anonymous client from
`ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:<manifest-digest>`.
A refused pull fails the run and names that reference. The repository token must
be allowed to create packages. If GitHub creates the package private, an
administrator must make it public and dispatch on main again. The workflow
never changes visibility or uses a PAT; it never stores credentials in files.
The repository source label links the package to gntik-ai/falcone-serverless.

The summary and `python-alpha-compiler-evidence` artifact contain the full
repository@digest, base tag/digests/read date, lock SHA-256, full recipe commit,
both build outputs and anonymous pull result. Evidence is uploaded on failure
where available. A comparison mismatch prevents publication. Local contract
tests cannot prove reproducibility, publication or anonymous retrieval: only
the authorized Actions run can provide that evidence.

## Delivery verification (B, issue #510)

The administrator reports [publisher run 50423340929](https://github.com/gntik-ai/falcone-serverless/actions/runs/50423340929)
built twice, compared successfully and published the complete compiler from recipe
`5c1a41b501921762a8503e02d74c89fe74fa2eea`. This comparison is an administrator
statement, not an independently downloaded artifact. The authorized build pod
pulled the complete image anonymously by digest:

`ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4`

[evidence/verification.json](evidence/verification.json) records the returned
image ID, retrieved hash-verified config, linux/amd64, exact lock hash and
componentize-py version, official base references and source hashes. The config
has the repository source label but **no recipe-commit label**. The administrator
accepted binding the stated recipe commit to the verified config digest
`sha256:50b6ed74b6bb52d31c35b4b7746eb9895b38e2845545be0654289454fe965b96`
for this run. Recipe identity and the build-twice comparison remain explicitly
administrator-stated, not read from the image or an independently fetched artifact.
The base references retain the administrator's immutable official repo-info
provenance; this run did not independently download base layers.

The initial build created one restricted pod in `in-falcone-staging`, with run
label `dc9ae12e-09a2-4662-8ae8-459f0fc8b4af`, no service-account token, a read-only
root filesystem, non-root UID, dropped capabilities, RuntimeDefault seccomp and
CPU/memory limits. Its exact specification is retained in
[evidence/build-pod.json](evidence/build-pod.json). It was deleted after copying
the component back; no installed object or Secret was read or changed.

The sample is [json-transform](../profiles/python/examples/json-transform/handler.py).
Its input has items a (quantity 2) and b (quantity 3), and its expected result is
`{"count":2,"names":["a","b"],"total":5}`. The sample's local test passes; this
was not proof of guest execution; the wrapped guest result is recorded below. In the approved pod, after copying `handler.py`
and `worker/wit/host.wit` into `/work`, the exact build command was:

```sh
componentize-py -d /work/host.wit -w function componentize -p /work handler -o /work/sample.wasm
```

The copied component measured **18,404,552 bytes**, SHA-256
`9059c85c09382d2573a6160c163b978762092dad14e43481030970678ed7f837`.
`wasm-tools component wit sample.wasm` (wasm-tools 1.240.0) produced the retained
[evidence/sample.wit](evidence/sample.wit). The binary was removed after inspection;
it is rejected output, not a retrievable approved artifact or consumer pin.
To reproduce inspection of a newly built component:

```sh
python3 worker/qualification/python/check_sample.py sample.wasm
```

The checker exits 1 for this measured sample. Its exact imports/exports and
rejection reasons are in [evidence/sample-inspection.json](evidence/sample-inspection.json).
It imports all eight Falcone interfaces **plus 25 unauthorized WASI 0.2.9
interfaces**, including filesystem, sockets, environment, CLI, random and clocks.
It exports the required handler interface **plus an `exports` interface**.
No adapters, WIT edits, extra host bindings or allowance expansion were used.

## Approved stub-WASI rebuild (second pod)

The administrator authorized a second build pod for this run with the
same namespace, run label, complete image and restricted posture. Its retained
specification is [evidence/stub-build-pod.json](evidence/stub-build-pod.json).
`componentize-py componentize --help` in that image confirms 0.25.1 supports
`--stub-wasi`: it replaces WASI imports with trapping stubs, and bakes the
build-time PRNG seed into the component. This is compatibility-only evidence,
not approval for secure randomness or production use. The exact rebuild was:

```sh
componentize-py -d /work/host.wit -w function componentize --stub-wasi -p /work handler -o /work/sample.wasm
```

The unchanged sample and repository WIT were copied with `kubectl cp`. Compilation
succeeded. The component was copied back, inspected with wasm-tools 1.240.0, and
the pod was deleted. No installed resources or Secrets were read or changed.
The rebuilt sample is **18,444,322 bytes**, SHA-256
`cdf0291e36dbe103f10a25c708155d6db3037aee7ca541d7aefd8cb25d270e5c`.
[evidence/stub-sample.wit](evidence/stub-sample.wit) and
[evidence/stub-sample-inspection.json](evidence/stub-sample-inspection.json)
retain the exact inspection. All eight Falcone imports remain, with no WASI
imports. Both exports remain: `exports` and `falcone:host/handler@0.2.0`.
The extra export **`exports`** violates the unchanged allowance. The checker
returns 1; this is a genuine compatibility rejection, never passing evidence.
The rejected binary is not published as a retrievable approved sample.

For clarity, these are all 25 unauthorized imports in the initial, unstubbed
sample (all removed by the rebuild):

- `wasi:io/poll@0.2.9`
- `wasi:clocks/monotonic-clock@0.2.9`
- `wasi:clocks/wall-clock@0.2.9`
- `wasi:random/random@0.2.9`
- `wasi:io/error@0.2.9`
- `wasi:io/streams@0.2.9`
- `wasi:cli/stdout@0.2.9`
- `wasi:cli/stderr@0.2.9`
- `wasi:cli/stdin@0.2.9`
- `wasi:cli/environment@0.2.9`
- `wasi:cli/exit@0.2.9`
- `wasi:cli/terminal-input@0.2.9`
- `wasi:cli/terminal-output@0.2.9`
- `wasi:cli/terminal-stdin@0.2.9`
- `wasi:cli/terminal-stdout@0.2.9`
- `wasi:cli/terminal-stderr@0.2.9`
- `wasi:filesystem/types@0.2.9`
- `wasi:filesystem/preopens@0.2.9`
- `wasi:sockets/network@0.2.9`
- `wasi:sockets/instance-network@0.2.9`
- `wasi:sockets/udp@0.2.9`
- `wasi:sockets/udp-create-socket@0.2.9`
- `wasi:sockets/tcp@0.2.9`
- `wasi:sockets/tcp-create-socket@0.2.9`
- `wasi:sockets/ip-name-lookup@0.2.9`

## Explicit-world generated-bindings rebuild (third pod)

The administrator authorized a third pod, retaining the same run label, namespace,
complete compiler digest and restricted posture. Its exact specification is
[evidence/bindings-build-pod.json](evidence/bindings-build-pod.json).
The unchanged repository `worker/wit/host.wit` was copied to
`/work/worker/wit/host.wit`; the reviewed `handler.py` and
[sample_app.py](sample_app.py) were copied to `/work/app`. The latter implements
the generated `wit_world.exports.Handler` protocol using the reviewed transform.
From `/work`, the exact commands were:

```sh
componentize-py -d worker/wit -w function bindings app
componentize-py -d worker/wit -w function componentize --stub-wasi -p app sample_app -o sample.wasm
wasm-tools component wit sample.wasm
```

Compilation succeeded. The copied component measured **18,353,583 bytes**, SHA-256
`45f1e304bef921ba6e8981ad0d9d5dc642ffd23306bb40ceabeaf9c676603143`.
The full printed component WIT is retained in
[evidence/bindings-sample.wit](evidence/bindings-sample.wit), with machine-readable
[evidence/bindings-sample-inspection.json](evidence/bindings-sample-inspection.json).
All eight imports match the allowance and no WASI imports remain. The exports
are still `exports` and `falcone:host/handler@0.2.0`; the checker exits 1.
The pod was deleted after verifying its run label and the rejected local binary
was removed. No installed resource or Secret was read or changed.

At that stage the extra `exports` export blocked revision 5, and the explicit
administrator stop condition was reached. The subsequent administrator decision
authorized the wrapper below while keeping the allowance unchanged.

The third build was **not executed in a cargo engine test**, because the explicit
stop condition was reached at export inspection, before validated compilation.
Local sample case tests do not establish guest execution. The prior run recorded this separate worker-image prerequisite failure
(no new worker smoke was attempted after the third build reached the stop condition):

SKIP: Python compatibility smoke: no released worker image exists yet.

This skip is not passing evidence. Compiler retrieval and compilation succeeded,
so the unavailable-compiler/sample skip does not describe this run. If those
artifacts cannot be obtained on a future run, report exactly:
`SKIP: Python compatibility smoke: published compiler and measured sample unavailable`.

## Approved handler-only wrapper (fourth pod)

The administrator authorized a fourth pod and a wac wrapper, retaining the
allowance. `cargo install --locked wac-cli@0.12.0` succeeded **before** pod
creation. wac reports `wac-cli 0.12.0`; no 0.11.0 fallback was used.
[evidence/wrap-build-pod.json](evidence/wrap-build-pod.json) records the exact
restricted pod in `in-falcone-staging`, labelled
`falcone.test/run=dc9ae12e-09a2-4662-8ae8-459f0fc8b4af`. It used the published
complete image digest, UID 65532, no service-account token, read-only root,
RuntimeDefault seccomp, dropped capabilities, and CPU/memory limits. No installed
object or Secret was read, changed or restarted. After compilation and copying
the output, deletion was requested after checking its run label. The deletion
wait timed out at 30 seconds; a subsequent named `get --ignore-not-found`
confirmed the pod was absent.
[evidence/wrap-image-verification.json](evidence/wrap-image-verification.json)
records the returned complete image/config digests and exact lock hash.

The same repository WIT, reviewed handler and `sample_app.py` were copied to
the same `/work/worker/wit` and `/work/app` paths as build 3. From `/work`:

```sh
componentize-py -d worker/wit -w function bindings app
componentize-py -d worker/wit -w function componentize --stub-wasi -p app sample_app -o sample.wasm
```

The retrieved inner component measured **18,359,884 bytes**, SHA-256
`d7b8c77617d9de0892ca4c7f5415420e1b8997b8aa9fdd82c6e32889c955e65a`.
It **does not** repeat the third build's `45f1e304bef9` prefix. Its inner
`exports` interface **does** contain function `init`. The full WIT and checker
rejection are retained as [wrap-inner.wit](evidence/wrap-inner.wit) and
[wrap-inner-inspection.json](evidence/wrap-inner-inspection.json).
No reproducibility of the Python rebuild is claimed.

[sample.wac](sample.wac) instantiates the inner component, passes its imports
through and exports only `falcone:host/handler@0.2.0`. From the repository root,
with the retrieved inner component at `target/python-510/inner.wasm`:

```sh
wac compose worker/qualification/python/sample.wac --dep falcone:python-sample=target/python-510/inner.wasm -o target/python-510/wrapped-1.wasm
wac compose worker/qualification/python/sample.wac --dep falcone:python-sample=target/python-510/inner.wasm -o target/python-510/wrapped-2.wasm
cmp target/python-510/wrapped-1.wasm target/python-510/wrapped-2.wasm
python3 worker/qualification/python/check_sample.py target/python-510/wrapped-1.wasm
```

Both compositions succeeded and were byte-identical. Both measured SHA-256
`f63d6873ef71b0759698011967748a3fd57bb4ca19db29fd76ec5e3e64139d1f`,
**18,361,759 bytes**. The wac source SHA-256 is
`fb9ed869f86367813ed2ca919e99bd3cc37416529c4b96de325e327b60b52913`,
also recorded in [verification.json](evidence/verification.json). wasm-tools 1.240.0 inspection
and the checker confirm exactly the handler export and all eight allowed
Falcone imports, with no WASI imports. Full WIT and passing metadata inspection
are [wrapped-sample.wit](evidence/wrapped-sample.wit) and
[wrapped-sample-inspection.json](evidence/wrapped-sample-inspection.json).
This establishes metadata compatibility only.

The operator-only [Python engine test](../../tests/profile_python_runtime.rs)
checks the measured digest/size, validates the raw component, checks imports
against the owner allowance, compiles through the worker's bounded trusted
compiler and invokes `host::execute` with the reviewed input and expected output.
It refuses capability calls. Run it with an absolute component path:

```sh
FS_TEST_NAMESPACE=in-falcone-staging FS_PYTHON_SAMPLE=/workspace/repo/target/python-510/wrapped-1.wasm cargo test --locked -p falcone-serverless-worker --test profile_python_runtime -- --ignored --nocapture
```

The initial 120-second compile CPU budget was exhausted before execution
(`compile_cpu_limit_exceeded`). The operator-only harness now allows 360 CPU
seconds and a 600-second wall deadline, without changing worker policy.
That earlier retry completed validated compilation but failed instantiation.
The [store-limit diagnosis](evidence/store-limit-diagnosis.md) retained the
underlying denied storage import: the harness passed empty grants. It is
historical diagnosis, superseded by the administrator-approved sample review below.

## Revision 5 reviewed sample execution

The administrator authorized changing only the sample test's grant setup, with
no worker runtime code or policy change. A Python function built on the function
world must be granted **all eight declared Falcone imports**, even when its
handler is pure. The harness grants sample-specific storage prefix
`python-510/sample`, HTTP host `python-510.invalid`, event topic
`python-510-sample` and workflow target `python-510-sample`; the other four
interfaces require no resource scopes. It checks all eight imports against the
unchanged allowance. Bindings still refuse capability calls and the host-call
budget remains zero. This pull request is the sample review; revision 5 lists
`json-transform` in `testedExamples`.

The existing measured component was reused; no fifth pod or rebuild was needed.
The exact engine command above passed: **1 passed, 333.02 seconds**, including
bounded trusted compilation. The handler output matched exactly:

```json
{"count":2,"names":["a","b"],"total":5}
```

This is in-process compatibility evidence, never security or cluster
qualification. [verification.json](evidence/verification.json) retains the
prior failed attempts as history and records this successful result separately.

The administrator accepted their statement in place of downloading the publisher
archive after HTTP 407: artifact `python-alpha-compiler-evidence`, ID
`17282956596`, [run 50423340929](https://github.com/gntik-ai/falcone-serverless/actions/runs/50423340929),
archive SHA-256 `4cb57315c903ff83b9b3c4c9178e73c77aa5f316ed87cb3e101ff3693b9dd2ae`.
It records the recipe commit, complete image and config digests above, exact
lock hash, two identical manifests/configs/seven layers and anonymous pull PASS.
This comparison and recipe/config binding are explicitly administrator-stated,
not independently downloaded evidence. The repository Dockerfile and exact
lock bytes also match the full recipe commit in local Git.

The administrator approved pinning without publishing a durable binary in #510.
Revision 5 pins the compiler, measured inner/wrapped hash and size, `sample.wac`
and exact reproduction commands. Byte-identical compositions prove wrapper
reproducibility only; no byte-identical Python rebuild is claimed. Local binaries
are not a durable published download. #505 publishes the component it proves.
Missing compiler/sample on a future run must report exactly:

SKIP: Python compatibility smoke: published compiler and measured sample unavailable

The pod smoke remains skipped under the administrator's decision:

SKIP: Python compatibility smoke: worker 0.2.0 requires a dispatcher token since #508; #505 owns the cluster proof.

Neither skip is passing evidence. Cluster API access was verified with a
read-only query for this run's labelled pods in `in-falcone-staging`; none remain.
No installed resource or Secret was read or changed. No Falcone or chart writes
were made. No visibility/access changes were attempted.

Matrix/schema SHA-256 values and evidence/source hashes are retained in
`verification.json`. Its revision 7 SHA-256 is
`fb0d4d7084fbba88c0f9d318a7d668cb173941638f1e0a346264fc09bb0331e8`.
After merge, the operator must record the owner PR/commit; no merge reference
exists in this checkout.
The embedded worker matrix is updated only as an exact data copy of owner v7;
worker runtime source is unchanged.

Pin readiness is separate from the trusted UTC window: December 22 refuses;
December 23, 27, 28, 29, 30 and January 1 and 31 are included; February 1 is
excluded. Production/unknown scope and an
disabled installation alpha switch refuse independently of readiness.
General Python status, security qualification and source builds stay disabled.
Full adversarial, leakage and crash-recovery qualification stays WAS-03
(#189/#53). R3 second review and administrator approval remain required. Rollback
publishes a later reviewed owner revision or disables installation alpha; retain
revision 4/5/6/7 evidence, published image and immutable consumer pins.

The current worker uses Wasmtime 48.0.12. Historical sample results above need
new engine/image qualification; see [the migration evidence](../../../docs/qualification/rc2/engine-48.md).
