# January Python compiler proposal — non-production, not security-qualified

Owner decision: administrator, 18 December 2026, issue #503. Window: January
2027 only. General Python status and source builds remain disabled. This recipe
is a proposal awaiting second review and administrator approval; it is not a
published compiler pin. No image digest has been selected. Readiness is false.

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

## Administrator publication prerequisite

Before building, approve this proposal and select a digest-pinned official
`python` base for linux/amd64. Supply `requirements.lock` beside the Dockerfile:
componentize-py==0.25.1 and every transitive dependency must have exact versions
and verified wheel SHA-256 hashes. Only binary wheels are permitted; tenant
sources, native extensions, Dockerfiles and install hooks are never accepted.
Commit the approved lock alongside the recipe in the later owner revision so
the recipe commit retrieves both inputs. The absent lock and absent base are
intentional blockers, not placeholders to
substitute with floating versions. No package is installed by this repository
change. Build in an authorized platform process with the approved immutable
base argument. Record the lock digest and recipe's full merged Git commit.
Rebuild with the same inputs and compare outputs before describing it as
reproducible. A verified upstream complete image may replace this recipe only
if it contains this exact toolchain and equivalent immutable evidence.

Publish the COMPLETE resulting compiler image to a retrievable platform registry;
record its repository@sha256 digest separately from the base image digest.
A base-only pin is insufficient. Verify the published image can be retrieved by
the installation. Generate the reviewed sample with the pinned compiler and
function WIT, inspect all imports/exports, record SHA-256 of exact component
bytes and byte count, then run a worker compatibility smoke in a restricted
per-run labelled pod in the authorized shared test namespace. Keep all evidence
labelled non-production compatibility-only. When compiler/sample artifacts are
unavailable, explicitly report `SKIP: Python compatibility smoke: published
compiler and measured sample unavailable`; this is not passing evidence.

Only after these measurements may a new owner matrix revision set readiness
`pinned` and populate compiler evidence. Current complete image, base digest,
lock digest, recipe commit, sample digest and sample size are all **unselected /
unmeasured**, represented by a null compiler record, never synthetic values.
Full adversarial, leakage and crash-recovery qualification stays WAS-03
(#189/#53). This proposal changes no runs or budgets.
