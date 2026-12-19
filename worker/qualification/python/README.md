# January Python compiler proposal — non-production, not security-qualified

Owner decision: administrator, 18 December 2026, issue #503. Window: January
2027 only. General Python status and source builds remain disabled. Issue #507
commits the administrator-approved base and wheel lock and adds the main-only
publisher. A successful publishing run is still required before there
is a published compiler pin. R3 second review and administrator approval remain
required for merge. Readiness is false.

The exact proposed toolchain is componentize-py **0.25.1**, embedding CPython
**3.14.0**, not a replacement release. Upstream verification:

- [v0.25.1 project metadata](https://github.com/bytecodealliance/componentize-py/blob/v0.25.1/pyproject.toml)
- [v0.25.1 build.rs](https://github.com/bytecodealliance/componentize-py/blob/v0.25.1/build.rs)
  identifies `v3.14.0-wasi-sdk-30` and the embedded `libpython3.14.so`.

The compiler's host Python version is distinct from embedded guest CPython.
Target architecture is linux/amd64. The approved profile is python-wasi-v1,
WASI 0.2.0, Wasmtime 49.0.5; its exact Falcone imports are in owner matrix v4,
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

## Follow-up verification (B)

Link the merged recipe commit and successful Actions run, recompute the lock
digest and inspect both build outputs. On a machine without GHCR login, pull
by the recorded digest; check linux/amd64, the source label, the package's
repository association and componentize-py 0.25.1 / guest CPython 3.14.0 evidence.
Confirm the installation pulls the same digest. Generate the reviewed sample
using that compiler and function WIT, inspect imports/exports, record exact
component SHA-256 and size, and run the restricted shared-cluster compatibility
smoke. Until then report `SKIP: Python compatibility smoke: published compiler
and measured sample unavailable`.

Owner matrix v4 remains pending-publication with a null compiler record. This
change sets no readiness and claims no runtime or security qualification.
General Python status and source builds stay disabled. Full adversarial,
leakage and crash-recovery qualification stays WAS-03 (#189/#53). Roll back by
reviewed revert, retaining immutable image digests and evidence; never delete
packages automatically or change existing consumer pins.
