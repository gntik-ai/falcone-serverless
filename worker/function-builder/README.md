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
128 KiB, for example:

```json
{"version":1,"language":"python","entrypoint":"main","sourceDigest":"sha256:<SHA-256 of exact source.py bytes>"}
```

`request.json` may include `environment: {"APP_NAME": "demo"}`; see
[Plain settings](#plain-settings), which holds for every language.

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
original bytes. During each call, `print()` and standard `logging` output go line
by line through `falcone:host/logging`, including when the call raises. Output is
limited to 200 lines and 16 KiB of UTF-8 per call, followed by one
`Further log output omitted` line. Partial final lines are flushed. Import-time
output is discarded. The profile has no process/thread metadata, so standard
logging records omit it; their timestamps come from the worker's clock (see
[Current time](#current-time-rc-1-issue-562)). Worker redaction remains the only output path.
Explicit low-level I/O is unsupported. Exceptions during a call become WIT
`handler-error.failed` with the exception type and message, truncated to 2048
UTF-8 bytes. Import-time exceptions fail the build.

The approved sequence is bindings for the source-specific `function` world derived
from `worker/wit/host.wit`,
componentization with `--stub-wasi`, then the unchanged `sample.wac` composition
that hides the extra initialization export. The shared `component_metadata.py`
checker is the same checker used by `check_sample.py`; the builder additionally
requires the source-specific owner import list, with no duplicates or missing imports.
Only the owner handler export is allowed.

Python components have the unused `name` and `component-name` sections stripped
after composition, before the size check and digest (issue #564); a failed strip
gives `BUILD_FAILED`.

Success writes `component.wasm` (at most 18 MiB, the deployment validator's
rounded-up sample limit) and atomically publishes `result.json` with `version:1`,
`status:"succeeded"`, `artifactDigest`, `componentSize`, `sourceDigest`, `build`
and `manifest`. Expected source failures write `version:1`, `status:"failed"`,
`code`, a fixed diagnostic `message`, and `line` for syntax errors, and exit 0.
Codes are `SOURCE_DIGEST_MISMATCH`, `SYNTAX_ERROR`, `ENTRYPOINT_NOT_FOUND`,
`IMPORT_NOT_AVAILABLE` (names the module), `UNSUPPORTED_IMPORTS`,
`COMPONENT_TOO_LARGE`, `BUILD_TIMEOUT` (one 300-second deadline across tools),
and `BUILD_FAILED`, plus `SETTING_NOT_ALLOWED` for invalid settings. Unexpected infrastructure errors exit nonzero. Diagnostics
never forward raw compiler stderr, paths, or environment contents. An old
component is removed before every build and after a rejected build.

## Current time (RC 1, issue #562)

Every new source build, in all six languages, imports `falcone:host/clock@0.2.0`
([clock.wit](../wit/clock.wit)). It is read-only and grants no other system access; WASI
clocks are still refused.

| Language | Calls that return the worker's time |
|---|---|
| Python | `time.time`, `time_ns`, `monotonic`, `perf_counter` (and `_ns` forms), `clock_gettime`, `gmtime`, `localtime`, `ctime`, `asctime`, `strftime`, `datetime.now`, `datetime.today` |
| JavaScript, TypeScript | `Date.now()`, `new Date()`, `Date()`, `performance.now()`, `performance.timeOrigin` |
| Go | `time.Now`, `time.Since` |
| Java | `System.currentTimeMillis`, `System.nanoTime`, `new Date()` |
| .NET | `DateTime.UtcNow`, `DateTime.Now`, `DateTimeOffset.UtcNow`, `DateTimeOffset.Now`, `Stopwatch` |

- **Python `zoneinfo`.** The C `datetime` type cannot read this clock, so a guest uses the
  standard library's Python `datetime` and, with it, the Python `zoneinfo`. Code that imports
  the private C modules `_datetime` or `_zoneinfo` does not get the current time from them.
- **UTC.** The local time zone is UTC. The time follows the worker's system clock, so it can be
  corrected forwards or backwards.
- **Steady clock.** It never goes back and has a resolution of 1 ms: enough for timestamps and
  durations, and too coarse to serve as a precise timer for timing side channels between
  workloads. Its origin is unspecified and differs between workers.
- **Initialisation.** No time is taken into a component while it is built or initialised in
  advance: every call sees its own time. In Python, JavaScript and TypeScript, a value read at
  import time is zero (1970). A Go package variable is read when the instance starts, which the
  worker does immediately before each invocation.
- **Accounting.** Each read is one host call, counted against the invocation's host-call budget
  and deadline like any other. A call that exhausts the budget fails with
  `host_call_budget_exceeded`, so a loop that polls the clock uses the budget up. The generated
  `maxHostCalls` of a source build is 1024, plus the helpers' share.
- **Waiting is unchanged.** Nothing sleeps. `time.sleep` in Python and timers such as
  `setTimeout` still trap, and waiting in Go, Java and .NET is still refused at build time.
- **Older components** keep their imports and behaviour, including fixed or synthetic time.
  Redeploy a Function with the new builder to get the current time. The new components need the
  new worker: after a rollback to the previous worker image they are refused because of the
  unknown import.

## Plain settings

Every language accepts `request.json` `environment`, for example `{"APP_NAME": "demo"}`, under
one shared check (`settings` in `builder.py`). These settings are built into the component: **they
are not for secrets**, and anyone who holds the component can read them. The rules are the ones
Falcone applies (issue #555):

- at most 32 settings;
- names match `^[A-Za-z_][A-Za-z0-9_]*$` (ASCII only); names that differ only in case are two
  settings;
- names containing SECRET, PASSWORD, TOKEN, KEY or CREDENTIAL, in any mix of upper and lower
  case, are refused;
- each value is a string without NUL, at most 4 KiB as UTF-8;
- all values together are at most 16 KiB as UTF-8. Names do not count, and the JSON object has no
  limit of its own beyond the 128 KiB of `request.json`.

A broken rule, or an `environment` that is not an object (`null` included), gives a failed result
with `SETTING_NOT_ALLOWED` (exit 0). Its message says which rule was broken, followed by the
setting's name when the name is valid text of at most 64 characters; it never holds a value. Build
evidence (`build.environment`) records only sorted names and the SHA-256 digest of the canonical
JSON object (sorted names, no whitespace), never values. A Python result always has it; the other
languages add it only when there is at least one setting.
[evidence/issue-555.json](evidence/issue-555.json) records what was verified.

The values are available before the user's code loads, including to top-level code and static
initializers. They are data in the generated source, never code. No WASI environment is imported:
the component's imports do not grow.

| Language | Read a setting | Unset name | Notes |
|---|---|---|---|
| Python | `os.environ["NAME"]` | `os.environ.get` gives `None` | restored before every call |
| JavaScript, TypeScript | `process.env.NAME` | `undefined` | `process` has `env` only, nothing else of Node.js; both are read-only (assigning throws) |
| Go | `os.Getenv("NAME")`, `os.LookupEnv` | `""`, `false` | set by an imported package's `init` |
| Java | `System.getenv("NAME")` | `null` | `System.getenv()` without a name is not available |
| .NET | `Environment.GetEnvironmentVariable("NAME")` | `null` | set by a module initializer |

A Go, Java or .NET build without settings generates the same source as before. A JavaScript or
TypeScript build without settings now has an empty `process.env`, so that reading an unset name
never fails; this changes its generated wrapper and `wrapper.digest` on purpose. TeaVM's own
`System.getenv` always answers `null`, so a Java build with settings replaces that one method
(`SettingsTransformer` in `FalconeJavaTool.java`). In Go, .NET and Java `build.wrapper.digest`
covers the trusted wrapper only; `build.environment.digest` identifies the values.

## JavaScript and TypeScript (beta, issue #524)

The same image, request, `result.json`, codes and confinement also build JavaScript and
TypeScript. The language selects the source file name:

```
build --language javascript --in /in --out /out    # /in/source.js
build --language typescript --in /in --out /out    # /in/source.ts
```

`request.json` is the same (`"language":"javascript"` or `"typescript"`, `entrypoint`,
`sourceDigest`). The source is **one ES module** of at most 1 MiB with `export function
main(params)` or `export default`, synchronous or `async`, returning a JSON value. The
default entry point is `main`; with the default name and no `main` export the default
export is used. A different `entrypoint` must be a named export of that name. `params` is
the invocation's JSON value (top-level `__ow_*` fields removed, as for Python). Only
standard JavaScript built into the pinned engine (StarlingMonkey) exists, plus `process.env`
with the [plain settings](#plain-settings): there is no other part of Node's `process`, no
`fetch`, file system or timer, and no packages.

**TypeScript is not type-checked.** esbuild only removes the types; a program with type
errors builds, and the types give no guarantee at run time. Imports are kept exactly as
written (`verbatimModuleSyntax`), so an import that only names a type must be removed.

`console.log`, `console.info`, `console.warn`, `console.error` and `console.debug` write one
line each to the invocation's log lines through `falcone:host/logging` (levels info, info,
warn, error, debug). Non-string values are written as JSON. This also holds for a console
method saved in a variable while the module initializes; output written during initialization
itself (at build time) is discarded. The limits are the Python
ones: 200 lines and 16 KiB of UTF-8 per call, then one `Further log output omitted` line.
An exception, a rejected promise or a non-JSON result becomes WIT `handler-error.failed`
with `Name: message` (the thrown value's text if it is not an error), at most 2048 UTF-8
bytes. The same failure is returned for an entry point that is not a function.

Extra result codes, all with fixed text that never contains tool output:

| Code | Cause |
|---|---|
| `SYNTAX_ERROR` | the module does not parse; `line` is the first offending line (invalid UTF-8 is line of the first bad byte) |
| `ENTRYPOINT_NOT_FOUND` | no export with the entry-point name (or default export for `main`), or an invalid name |
| `IMPORT_NOT_AVAILABLE` | any `import`, `export ... from` or `import()`; the message names the module (`node:fs`, `lodash`, `./other.js`), or says `computed import()` when the name is not a literal |
| `WASM-UNSUPPORTED-API` | `eval`, `new Function` / `Function(...)` or `require`, also through `globalThis`/`self`: the profile's unsupported-API diagnostic |
| `SETTING_NOT_ALLOWED` | an `environment` that breaks the [plain settings](#plain-settings) rules |

The checks read the syntax tree, so text in strings, comments and regular expressions does not
count and a module's own binding named `require` or `Function` is allowed. They are best effort
(an alias such as `const F = Function` is not followed); the engine itself is the boundary. A module whose
top-level code throws fails the build with `BUILD_FAILED`.

How it is built (`js_builder.py`): the pinned esbuild parses the module and, for
TypeScript, removes the types. `check_source.mjs` then parses the result with acorn 8.17.0 (pinned
by integrity in the lock file; it reads the module, never runs it) and checks unsupported APIs,
imports and exports. **The wrapper is generated from the
adapter's existing `worker/src/adapters/javascript/wrapper.mjs`, not from a second copy**:
the image carries that file and `derive_wrapper` applies anchored rewrites to it (raw
params in, a full `console`, name and message of an exception, no storage or context
capability). A rewrite whose anchor moved fails the build; a unit test covers every anchor.
The log-only console is a module of its own, imported before the user module so that no user
code sees the engine's console. esbuild then bundles these with the wrapper into one module; `jco componentize` (with
`--disable all`) builds it against the `function` world of `worker/wit/host.wit`.

**Finding on the recorded recipe:** `worker/qualification/javascript/build-profile.sh` runs
`wasi-virt --deny-all`, but the pinned wasi-virt revision `bca61c2` has no such flag:
encapsulation of every WASI interface is its default, and it refuses (`no matching
imports`) a component that imports no WASI. With `--disable all` the raw component imports
none, so the builder runs `wasi-virt` (default encapsulation, no `--allow-*`) only if the
raw component still declares a `wasi:` import. The result is checked in both cases exactly
as for Python: `component_metadata.inspect_wit` and an exact comparison with the source-specific
`falcone:host/*@0.2.0` imports of the allowance and the single handler export.

The tools are pinned in `worker/qualification/javascript/versions.toml` (jco 1.41.0,
componentize-js 0.23.0, wasi-virt at a git revision, Node.js v26.13.0) plus esbuild 0.28.2.
`install_js_tools.py` checks each downloaded archive against its SHA-256 while the image is
built; `js-tools/package-lock.json` pins every other npm package by integrity. Node.js needs
`libatomic.so.1`, which the slim base image lacks: the Dockerfile copies it from the pinned Rust
image to `js/lib`, its SHA-256 is checked against `versions.toml`, and `LD_LIBRARY_PATH` names
that directory for Node.js processes only. componentize-js starts `wizer` without `HOME`, so
jco is given a launcher (`js/wizer`) that sets `HOME=/tmp`; otherwise a numeric UID with no
home directory cannot build. The Dockerfile
fetches the source archive of the wasi-virt revision, checks its SHA-256 from `versions.toml`,
and builds it with `--locked` in a digest-pinned Rust image. A build itself needs no network.

**Compiler identity.** The owner matrix is built into this image, so it cannot hold the
image's own digest. For JavaScript and TypeScript the recorded compiler is the toolchain
(`kind: toolchain`: tools by version and SHA-256, base image, architecture, recipe digest and
one digest over that list). It replaces the compiler image digest of issue #524's criterion 5;
**Falcone pins and records the builder image's own digest**, not this repository.
`build.compiler` in `result.json` carries the record, and the image build fails
(`toolchain.py`) if it does not describe what is being built. After changing a pin, the base
image or a file in `toolchain.RECIPE`, publish a new matrix revision: the failure prints the
expected record. See the [matrix contract](../../docs/contracts/language-profile-matrix.md).

**Reproducibility.** JavaScript components are **not** byte-reproducible with these tools:
building the same source twice gives different digests (observed 23 bytes apart in size and
millions of differing bytes: componentize-js snapshots an initialized SpiderMonkey heap whose
state is not deterministic). `qualify.py` builds the same source twice and records both in
`repeatability-javascript.json`; never treat equal or different digests as meaningful.
Source digests always hash the exact input bytes, and the build record carries the digest of
the generated wrapper, which is deterministic.

Size and time of one component are in `timing-javascript.json` (cold = first build, warm =
the same source again; whole container run). [evidence/issue-524.json](evidence/issue-524.json)
records a sandbox measurement (about 12.1 MB, roughly 13 s cold and 10 s warm) and says what
it is not: the CI run of the real image is the authoritative record.

### Admitting the JavaScript profile in a pool

Nothing here admits it. The worker's `interactive_profiles` setting (version 2/3 worker
configuration) lists the profiles an interactive pool runs, compared exactly with
`name@version` of the request's `language_profile`. The builder's manifest says
`{"name": "javascript", "version": "1.41.0"}` for both JavaScript and TypeScript, so a
dispatcher that passes the manifest's `languageProfile` through unchanged needs this from the
chart for the pool that runs these components:

```toml
interactive_profiles = ["python@1", "javascript@1.41.0"]
```

The alpha chart renders `interactive_profiles = ["python@1"]` and that default stays.
**For gntik-ai/falcone to confirm:** this repository cannot see which identifier the
dispatcher sends. For Python the alpha execution identifier is `python@1`, although the
builder's manifest says `python@<compiler version>`. If Falcone maps JavaScript in a similar
way, the entry must be the mapped `name@version` instead; no such mapping is defined here.
The owner matrix keeps JavaScript `disabled` for production, and the allowance is
non-production only with `sourceBuilds` and `securityQualified` false. Neither Falcone nor
the charts changed here.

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

`cargo test --workspace --locked` runs the [plain settings](#plain-settings) tests
(`test_settings.py`, through `worker/tests/function_builder_settings.rs`). It needs Python 3.11
or later; it runs the generated JavaScript, Go and Java sources where Node.js, Go and a JDK are
present, and the .NET source when `FS_DOTNET_TOOLS` names the pinned tools.

Those tests do not build components. `builder_setting_components` in `function_builder_runtime`
does, in the same `cargo test` run, when `FS_BUILDER_IMAGE` names a function-builder image of this
checkout: it builds two-setting components in JavaScript, TypeScript, Go, Java and .NET, checks
that their imports equal those of a build without settings, builds components with `GREETING`,
`mode_x` and the largest sizes in all six languages, and runs them with the worker engine. It uses Docker, or the
shared cluster with `FS_TEST_CLUSTER=1`, `FS_TEST_NAMESPACE_MODE=shared` and `FS_TEST_NAMESPACE`.
Without `FS_BUILDER_IMAGE` it reports that it skipped.

```
docker buildx build --platform linux/amd64 --load -f worker/function-builder/Dockerfile -t falcone-function-builder:test .
python3 -m unittest discover -s worker/function-builder -p 'test_*.py' -v
python3 worker/function-builder/qualify.py --image falcone-function-builder:test --out target/function-builder
FS_BUILDER_CASES="$PWD/target/function-builder" cargo test --locked -p falcone-serverless-worker --test function_builder_runtime -- --ignored --nocapture
```
The root `Cargo.toml` builds dependencies (not workspace crates) with `opt-level = 2` in the dev profile, so the engine test compiles components with an optimized Cranelift.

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

To check that a change leaves builds without settings alone, `compare_no_settings.py` builds the
same source in all six languages twice with a published baseline image and once with this
checkout (`--image`, or by default the checkout's builder files mounted over the baseline image;
that default does not see changes to anything else in the image). Component bytes must be equal
where the baseline repeats its own; otherwise the wrapper and source digests, imports and other
build records must be, and no byte comparison is claimed.

```
python3 worker/function-builder/compare_no_settings.py --baseline-image ghcr.io/gntik-ai/falcone-function-builder:sha-BASE_COMMIT --out target/no-settings.json
```

It takes `--backend cluster` under the gate below, as does `qualify.py`, whose `--overlay` mounts
the same files.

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


The same `cases.json` (including log ceilings, multibyte output, exception logs,
and settings) can be executed in a restricted shared-cluster worker test pod:

```sh
cargo test --locked -p falcone-serverless-worker --test function_builder_runtime --no-run
cargo build --release --locked -p falcone-serverless-worker --bin artifact-compile-child
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  python3 worker/function-builder/cluster_runtime.py \
  --image ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4 \
  --cases target/function-builder-cluster \
  --runner target/debug/deps/function_builder_runtime-<hash> \
  --compiler target/release/artifact-compile-child
```

Use the executable path printed by Cargo, and only trusted repository-built
runner/compiler binaries. The harness skips explicitly without `FS_TEST_CLUSTER`,
requires the authorized shared namespace, labels all fresh objects, verifies
ownership during cleanup, and deletes its pod and deny-all NetworkPolicy even
on failure. It never uses credentials to invoke a Function. The compiler image
supplies the matching userspace; the staged worker executes validated components.
The assembled builder image and anonymous pull check still require the main
publication workflow; prototype staging runs do not establish that evidence.

[Issue #525 staging evidence](evidence/issue-525.json) records the six corrected
prototype builds and their passing restricted-pod worker runtime checks.

## Go beta (issue #531, staging only)

`build --language go --in /in --out /out` reads `source.go` and the same version-1
`request.json`, with `language: "go"` and `entrypoint: "Main"` (also the default).
The single source must be `package main` with `func Main(p T) (R, error)`.
T and R can be any JSON type, including structs, lists, scalars and `any`.
The generated generic wrapper removes top-level `__ow_` keys from JSON objects, decodes T,
calls Main and encodes R. Nested keys are retained. Errors, invalid JSON,
non-JSON results and recovered panics produce WIT `failed`, with a UTF-8 message of at
most 2 KiB. Syntax and type errors use `SYNTAX_ERROR` and the source line; a missing or
incompatible Main uses `ENTRYPOINT_NOT_FOUND`. [Plain settings](#plain-settings) are read with `os.Getenv`.

Only the standard library from the pinned Go installation is eligible. The builder's
checker compiles the existing `compat_go` rules directly, with that standard-library
catalogue instead of the qualification fixture's smaller catalogue. It keeps the same
codes and source lines for cgo, process APIs, compiler directives, modules and reflection.
It refuses cgo, unsafe, syscall, os/exec, net (including subpackages), plugin,
go:generate and go:linkname, including import aliases. Escaped imports and other compiler
directives (including `//export` aliases hidden after another comment) and bodyless functions are refused conservatively. No go.mod from a tenant is accepted, no generator
runs, and no module is fetched. Compiler diagnostics returned to users are fixed messages
and line numbers; arbitrary compiler output is never returned.
The trusted parser reserves identifiers starting with `falcone` and refuses package-level
shadowing of Go builtins, so tenant code cannot alter the generated adapter or its limits.
Local builtin shadowing inside user functions is allowed.

Tools come from `worker/src/qualification/go_versions.toml`: TinyGo 0.44.0, Go 1.26.11,
wasm-tools 1.258.3. Archives are verified by SHA-256 before extraction at image build time.
The Go installation comes from the proxy.golang.org toolchain ZIP, whose own SHA-256
is pinned in `go-proxy.toml` and included in the recipe digest. At image installation,
the installer also verifies the unchanged qualification go.dev archive and requires its
`bin/go` to match the proxy's byte for byte. Both downloads must succeed; there is no
unverified download fallback. The proxy ZIP hash measured in this sandbox is
`e1edb778de0aa08c8e827f5a873b35a46afe680fb241482c531725b2355e470d`.
The comparison with the go.dev archive has not run here: the sandbox's outbound proxy
returns HTTP 407 for go.dev and dl.google.com. The locally provisioned pinned Go
executable matches the proxy executable (SHA-256
`95499375c24b610cdc9e3684cec920174ec4c4f3f66d35b4332107f0f7d3d27d`). Each source build sets GOTOOLCHAIN=local, GOPROXY=off,
GOSUMDB=off, GOWORK=off, CGO_ENABLED=0, pinned tool paths and private scratch/cache paths.
Its container has no network. No tenant native program is executed.

The trusted TinyGo source has two anchored log hooks, installed by `install_go_tools.py`:
its WASIp2 stream writer and builtin putchar call the generated wrapper's guest-local sink.
These hooks capture fmt, log, os.Stdout, os.Stderr, print and println, including references
captured during initialization. Initialization output is discarded. Every invocation resets
the sink: 200 lines and 16 KiB, then one `Further log output omitted` marker; a final partial
line is flushed. Only WIT `falcone:host/logging` leaves the guest. The wrapper and exact hook
recipe are covered by the compiler identity. The pinned source anchors fail closed on drift.

System startup uses the reusable core modules in `system-stubs/`. The raw world includes
falcone:host/function and wasi:cli/imports@0.2.0. After TinyGo builds it, pinned wasm-tools
unbundles the Go core module; Binaryen 132 (already integrity-pinned by the jco lock file)
merges the stand-ins into that module. Environment, clocks, streams and preopens share
Go's memory rather than allocating another memory. Empty environment (plain settings are set
inside the guest) and argument lists,
no initial directory and no preopened directories keep ambient data inaccessible. Input
streams are closed, and filesystem operations trap because no file handles can exist.
Trusted compiler hooks route printed text through the bounded Function log sink.
The clock stand-ins read `falcone:host/clock`
(see [Current time](#current-time-rc-1-issue-562)). In components built before issue #562 they
supply fixed wall time and synthetic monotonic progress only, so dates are not usable there.

The builder re-embeds the world and componentizes the merged module; Go does not use
`compose` or wasi-virt. A binary-section guard rejects output unless exactly one core
memory is defined. The final metadata gate accepts only allowance imports and the handler
export; worker validation, runtime limits and ALLOWED_IMPORTS are unchanged. The allowance
adds only WASI random to the eight Falcone interfaces; actual components need not import
every allowed interface. Any unresolved system-interface import is refused.

Revision 9 adds `goBuildAllowance`, decision `administrator-2026-12-25`, non-production
only, the same window through 2027-02-01 exclusive. `sourceBuilds` and `securityQualified`
remain false and Go stays disabled. Its compiler record is a toolchain identity, verified
against the Go pins, integrity-pinned Binaryen, base, architecture and recipe during image
build, then copied
into each result. It makes no claim of a measured image digest or security qualification.
Python is byte-for-byte unchanged; only JavaScript's recipeDigest and compiler digest change
because the shared Dockerfile grows. Rollback publishes a higher owner revision without Go.
Staging separately pins and deploys a merged builder image through falcone-charts.

The image regression builds one Go component (json-transform.go) to keep within the existing
time limit. The real-engine test runs every Go case through the supervised compiler, cache
and `host::execute` with 100,000,000 fuel and 1,024 host calls. Its separate one-instance test
invokes it twice, then tests errors, panics,
UTF-8 message bounds, stdout/stderr/builtin prints, both log ceilings, and another successful
request after those failures. Unit tests cover every static refusal and source-line diagnostics.
The repeated-instance qualification helper does not set store fuel before initialization;
its host-call limit is 1,024 across the entire sequence. Per-attempt fuel is enforced by
the separate production execution path above, as approved by the administrator.
The cluster backend uses the same cases under FS_TEST_CLUSTER=1 and the restricted shared
namespace harness; the default run does not claim cluster qualification.

The approved single-memory recipe passes all eleven Go runtime cases on Wasmtime 49.0.5,
both through supervised compilation/cache/`host::execute` with the manifest budgets and in
one reused instance. This includes json-transform twice, errors, panics (including nil),
2 KiB UTF-8 failure messages, stdout/stderr/builtin printing, both log ceilings, and a
successful request after failures and log overflow. The measured component is 573,162 bytes,
with one core memory, and imports only falcone:host/cancellation@0.2.0,
falcone:host/logging@0.2.0 and wasi:random/random@0.2.0.

[evidence/issue-531.json](evidence/issue-531.json) records the local measurements and checks.
Docker/image and cluster tests were not run in this review step, as directed by the
administrator; the existing workflow runs the image and engine regression. These local
results establish beta compatibility only, not production readiness or security qualification.

## Java beta (issue #532, staging only)

`build --language java --in /in --out /out` reads `Function.java` and the version-1
`request.json` with `language: "java"`; `entrypoint` is `main` (the default). One source file,
in the default package, no libraries:

```java
import java.util.Map;
public class Function {
    public static Object main(Map<String, Object> params) { return params; }
}
```

**This is a subset of Java, not a JVM.** javac compiles the source with `--release 21` and
`-proc:none`; TeaVM 0.14.1 translates it to one JavaScript module; the JavaScript profile's own
bundling, componentize and import check follow. What TeaVM does not implement does not exist.
Dates and elapsed time come from the worker (see [Current time](#current-time-rc-1-issue-562));
components built before issue #562 have no real clock.

`params` holds Map, List, String, Double, Boolean and null, with top-level `__ow_` keys removed.
The result may hold those, plus Integer, Long, Short, Byte and Float; anything else fails the
call. An exception is the failed result `class.Name: message`, at most 2 KiB. `System.out` and
`System.err` (levels info and error) go to the Function's log: 200 lines and 16 KiB per call,
then one `Further log output omitted` line. The two streams are the same objects for the life of
the instance, so a `System.out` kept in a static field keeps working on later calls.

| Code | Cause (with the source line) |
|---|---|
| `SYNTAX_ERROR` | the source does not parse or type-check |
| `ENTRYPOINT_NOT_FOUND` | no `Function.main(Map<String, Object>)`, or a package declaration |
| `IMPORT_NOT_AVAILABLE` | a package that does not exist here, or a class or method TeaVM lacks, named (`java.util.StringJoiner`) |
| `WASM-UNSUPPORTED-API` | threads and executors, `wait`/`notify`, files, sockets, reflection by name, class names starting `Falcone` |
| `WASM-PROCESS-SPAWN` | `ProcessBuilder`, `Process`, `ProcessHandle`, `Runtime.exec` |
| `WASM-NATIVE-LIBRARY` | native methods, `loadLibrary`, `java.lang.foreign` |

The refusals are decided from what javac resolves in the source (`FalconeJavaTool.java`, which
drives javac and TeaVM in one JVM and never loads user classes). They are diagnostics; the
component's imports are the boundary. `FalconeBridge.java` is the generated side: it converts the
JSON and collects `System.out`.

**Size: there is little room.** `json-transform.java` gives about 15.5 MiB of the 18 MiB limit
(`String.format` alone is about 2.5 MiB); a larger program is refused with `COMPONENT_TOO_LARGE`.
The component must also define exactly one core memory, the worker's limit; anything else is
`BUILD_FAILED`.

**Fuel.** Starting a Java component needs more than 100,000,000 fuel (json-transform passes at
110,000,000), so the Java manifest says 220,000,000. The engine has no JIT: character-set
encoding (`getBytes`, `new String(bytes, ...)`) is very expensive in fuel.

The JDK (Temurin 21.0.13.1+2) and TeaVM jars are pinned by version and SHA-256 in
`java_versions.toml` and installed by `install_java_tools.py` while the image is built (with a few
retries, for Maven Central's 429); `jmods`, `src.zip` and man pages are left out. A build needs no
network. TeaVM's compiler API is used because the pinned `teavm-cli` jar cannot start on its own
(its command line needs `commons-cli`, which it does not contain).

Matrix revision 10 adds `javaBuildAllowance` (see the
[matrix contract](../../docs/contracts/language-profile-matrix.md)); Java stays `disabled`, with
`sourceBuilds` and `securityQualified` false. [evidence/issue-532.json](evidence/issue-532.json)
records the local checks. The image build and cluster tests were not run here.

## .NET beta (issue #533)

`build --language dotnet --in /in --out /out` reads one UTF-8 `Function.cs` and a
version-1 `request.json` with `language: "dotnet"`. The entry point is `Main` (the default):

```csharp
using System.Text.Json.Nodes;
public static class Function {
    public static JsonNode? Main(JsonObject p) => new JsonObject { ["hello"] = p["name"]?.DeepClone() };
}
```

This is C# only: no user project, extra source files, NuGet packages, F#, VB, Dockerfiles or
build hooks. Records, LINQ, string interpolation and `System.Text.Json.Nodes` are supported.
Use JsonNode/JsonObject for results. Serializing your own classes by reflection is unavailable
under NativeAOT trimming; use JSON nodes instead. Trimming diagnostics are refused with
`WASM-UNSUPPORTED-API`; not every reflection-dependent operation can be detected at build time.

These are **preview tools**, not a production .NET runtime. `dotnet_versions.toml` pins the SDK,
Componentize.NET, NativeAOT LLVM packages (including the wasi-wasm runtime), ILLink tasks, WASI SDK
and wasm-tools by version and SHA-256. `install_dotnet_tools.py` installs them at image build time.
A source build restores only from that local package folder, with cleared NuGet sources and
fallback folders and a fresh per-build cache. The .NET builder requires an executable
`/work` mount because NuGet package tools run from that cache; Docker tmpfs mounts must
include `exec` (as in `qualify.py`). The pinned project comes from
`worker/qualification/profiles/dotnet/Example.csproj`; the generated copy removes its duplicate
ILCompiler reference because Componentize.NET already adds that reference.

The builder uses `dotnet build`, then `wasm-tools component unbundle` with a 100,000-byte
threshold. Go and .NET share the Binaryen merger and small WASI stand-ins; .NET also supplies
terminal, exit and poll stand-ins. It then embeds the Function WIT and creates the component.
There is no wasi-virt or compose step. A component with anything other than one core memory,
more than 18 MiB, or imports outside the allowance is refused. No worker limits or
`ALLOWED_IMPORTS` change. Randomness is normalized to `wasi:random/random@0.2.0`.

Wall and monotonic time come from the worker (see [Current time](#current-time-rc-1-issue-562)).
In components built before issue #562, wall time is fixed at 2000-01-01 UTC and the monotonic
counter is synthetic. Waiting (`Task.Delay`, `Thread.Sleep`) is unavailable. Files, network, processes,
threads, reflection emit, unsafe code, `DllImport`, `LibraryImport` and `#r` are refused by
Roslyn parsing and resolved symbols, with the existing diagnostic code and source line.
Conditional compilation (`#if`, `#elif`, `#define`, `#undef`) is refused with
`WASM-UNSUPPORTED-API` and its line. Importing `System.Threading.Tasks` and using task
types is allowed; thread creation, parallel execution and waiting are unavailable.
Compiler warnings are refused as well as errors (including unused locals and nullable
assignment warnings), with the compiler diagnostic ID in the message (also for errors).
For example, `p["name"].ToString()` produces CS8602: use `p["name"]!.ToString()`
when the key is guaranteed, or `p["name"]?.ToString()` to handle a missing value.
Syntax and type errors use `SYNTAX_ERROR` and their line. Namespace declarations are not
supported; wrapper identifiers beginning `Falcone` are reserved.
The preview checker conservatively rejects all `stackalloc`, including safe Span usage,
and System.IO types other than TextWriter, StringWriter, TextReader, StringReader,
MemoryStream, Stream and SeekOrigin. This includes harmless `IOException` and `Path.Combine`.
Blocking and timed `SemaphoreSlim.Wait`/`WaitAsync`, `PeriodicTimer`, timed
`CancellationTokenSource` constructors and `CancelAfter` are refused too. These checks are diagnostics; the component import gate is
the sandbox boundary.

The generated `HandlerExportsImpl` invokes `Function.Main`, removes reserved `__ow_` input
keys, and translates exceptions to a WIT failed result containing type name and message,
cut at a UTF-8 boundary to at most 2 KiB. `Console.Out` and `Console.Error` use a shared writer
that calls `falcone:host/logging@0.2.0`: 200 lines and 16 KiB per invocation, followed by one
`Further log output omitted` marker. Partial lines flush on return or exception. Counters reset
for every call, including calls in the same instance. The manifest provides 500,000,000 fuel
and 256 MiB memory; the administrator measured about 55 million fuel just for startup.

Matrix revision 11 adds `dotnetBuildAllowance`, decision `administrator-2026-12-25`, using the
same non-production window as the other beta builders. Status stays `disabled`, and
`securityQualified` and `sourceBuilds` stay false. Reverting the allowance requires a new,
higher matrix revision. Deployment remains a separate falcone-charts staging action.

`qualify.py` records the tested C# text and cases for `function_builder_runtime` via
`FS_BUILDER_CASES`. They cover json-transform twice in one instance, errors, UTF-8 truncation,
stdout/stderr, both log limits, recovery after failure and every refused construct. The cluster
harness uses these same cases in restricted pods, gated by `FS_TEST_CLUSTER` with an explicit
skip message. Local source-checker tests can use `FS_DOTNET_TOOLS` pointing at installed tools.
See [evidence/issue-533.json](evidence/issue-533.json) for what was actually verified in this run;
an unrun image or engine test is not runtime qualification.

Qualification opts into `FS_BUILDER_DIAGNOSTICS=1` on the builder container. Failed tools
print their final 64 KiB of output to stderr, including compiler errors and timeout output;
the cluster harness retrieves those logs before cleanup. This switch is for repository-owned
test sources only: diagnostics can include source text and paths. Normal tenant builds keep
raw diagnostics out of both logs and `result.json`.

The GitHub **Beta function builder** check must prove the complete pinned image build,
local-only NativeAOT restore, real component imports and memory count, and all engine cases.
The sandbox's closed Microsoft experimental feed prevents those image/runtime measurements
locally; the local Roslyn and stand-in tests do not establish them.

### Granted HTTPS calls (RC 1, issue #549)

Python sources may `import falcone` and call
`falcone.http(method, url, headers=None, body=None)`. JavaScript and TypeScript
sources use `falcone.http(method, url, {headers, body})`; awaiting the result is
also supported. Headers may be a mapping/object or a list of name/value pairs.
Bodies may be UTF-8 strings or bytes (`Uint8Array` in JavaScript). The returned
record has `status`, `headers` (name/value pairs, retaining duplicates), and
`body` (bytes). Only sources that reference the helper receive its wrapper and HTTP-specific world.
Plain Python and JavaScript/TypeScript sources retain the existing host.wit world,
imports and build behavior, including the existing HTTP import. Only helper users
select the HTTP-specific world: its exact imports are `sourceImports` plus
`httpHelperImports` (cancellation, logging and HTTP). An import alone grants no
network access. The manifest host-call budget is 1024 for plain sources (issue #562) and
rises to 221 only for helper users. Other language worlds stay unchanged.

The worker permits HTTPS on port 443 to an exactly granted DNS host only. All
DNS answers must be public, the connection is pinned to a checked answer, and
the pod's native CA roots verify the certificate and host name. There is no
private-address exception. Native root discovery honours `SSL_CERT_FILE` and
`SSL_CERT_DIR`; these are trusted deployment settings and can replace the roots. Redirect responses are returned;
they are never followed. `Host`, `Connection`, `Content-Length`,
`Transfer-Encoding`, and every `Proxy-*` header are reserved.

Each attempt permits 20 calls, with aggregate 1 MiB request and response ceilings.
Each call ends within 10 seconds or the remaining attempt deadline, and attempt
cancellation closes its connection. Failures contain only `HTTP_DENIED`,
`HTTP_TIMEOUT`, `HTTP_LIMIT`, or `HTTP_FAILED`; cancellation and failed exchanges
use the existing aborted (`cancelled`) WIT result and become `HTTP_FAILED` in
these helpers. Exceeding the 1 MiB request or response ceiling fails the entire
attempt as `buffer_limit_exceeded`, even if the Function catches `HTTP_LIMIT`.
Catching `HTTP_LIMIT` from the 21st call can leave the attempt successful.
An HTTP operation that may have sent application bytes and is unacknowledged preserves the worker's uncertain
outcome, even if source code catches its error. HTTP records contain method,
host, status (zero for a failed exchange), and duration in milliseconds; the
worker adds no URL path, query, headers, or body to those records.
These transport records cover calls that reached the binding after the destination
gate and DNS checks. Gate refusals, DNS failures and exhausted call budgets do not
produce a transport record. A detached timed-out binding may finish its record
after the attempt log has been collected. Denial audit events remain in #152.

Production dependency: `rustls-native-certs = "=0.8.5"`, administrator-approved
for #549 and already present in Cargo.lock. Native roots are loaded once; an
empty root store fails closed. The worker image supplies Debian's CA bundle.

Deployment draft for the administrator: after #551 and before the runtime
secrets change, build the worker and builder from this commit, record both
immutable image digests, and run their qualification checks. Before rendering,
the administrator must update `deploy/alpha/allowance-pin.json` to the approved
revision 15 matrix digest (which includes the revision 14 refresh of issue #555)
and set its `matrix_version` to `15`. Until the pin is updated the default renderer
intentionally refuses this matrix. Deploy to
falcone-staging only after the separate Falcone and falcone-charts changes and
administrator approval. Verify one granted and one ungranted host from a
Function. Roll back using the previous two image digests; a contract rollback
requires a higher matrix revision. This change does not start or queue a build,
publication, or deployment, and does not provide new image digests.

### Workspace secrets (RC 1, issue #550)

Python sources may `import falcone` and call `falcone.secret(name)`. JavaScript and
TypeScript sources call `falcone.secret(name)` on the global. Both return the value as a
string, synchronously. A name the verified revision does not name for this attempt raises
`SECRET_DENIED`; any other failure raises `SECRET_FAILED`. The helper keeps a value for the
current invocation only, so reading the same name again costs no host call.

Static analysis selects the helpers a source uses: `secret`, `http` or both. A source that
uses the secret helper is built against `sourceImports` plus `secretsHelperImports`
(`falcone:host/secrets`), and its manifest host-call budget grows by 16. A source that does
not use it keeps its world, imports and budget. A component with the import runs only when
the revision declares it in its imports and the execute request carries the names; see
[workspace secrets](../../docs/contracts/worker-execution-api/execution-api-v1.md#workspace-secrets).

Do not build a value into source or settings. The worker redacts the value, its base64 and
its URL-encoded forms from results and logs, not other transformations of it.

### Go, Java and .NET capabilities (RC 1, issue #566)

These helpers use the same versioned host HTTP and secrets interfaces as Python and
JavaScript. The verified revision must grant the HTTPS host and name the workspace
secret. A missing or ungranted name raises `SECRET_DENIED`; `SECRET_FAILED` means a
host read failed. `SECRET_UNAVAILABLE` stops admission before the Function runs.
Secret values stay out of build inputs and artifacts.

Go imports the builder-owned package at the one fixed path below. `HTTP` returns
`(Response, error)` with `Status`, `Headers`, `Body` and `Text()`. Error text is the
code, without destination, certificate or secret details.

```go
import "falcone.local/go-profile/bindings"
// Inside Main:
secret, err := falcone.Secret("SERVICE_TOKEN")
if err != nil { return nil, err }
response, err := falcone.HTTP("POST", "https://api.example.com/events",
    map[string]string{"authorization": "Bearer " + secret}, []byte("hello"))
if err != nil { return nil, err }
return response.Text(), nil
```

Java's supplied `Falcone` class exposes `http` and `secret`; `Response` has `status`,
`headers`, `body` and `text()`. It calls the JavaScript helper through the trusted
TeaVM bridge. The exception's message is the error code.

```java
String secret = Falcone.secret("SERVICE_TOKEN");
Falcone.Response response = Falcone.http("POST", "https://api.example.com/events",
    Map.of("authorization", "Bearer " + secret), "hello".getBytes(StandardCharsets.UTF_8));
return response.text();
```

.NET's supplied static `Falcone` class exposes `Http` and `Secret`; `Response` has
`Status`, `Headers`, `Body` and `Text`. The exception's message is the error code.

```csharp
var secret = Falcone.Secret("SERVICE_TOKEN");
var response = Falcone.Http("POST", "https://api.example.com/events",
    new Dictionary<string, string> { ["authorization"] = "Bearer " + secret },
    Encoding.UTF8.GetBytes("hello"));
return JsonValue.Create(response.Text);
```

HTTP failures are `HTTP_DENIED`, `HTTP_TIMEOUT`, `HTTP_LIMIT` and `HTTP_FAILED`.
Redirects are returned, never followed. Bodies remain bytes; text is decoded as
UTF-8. Existing host rules still enforce HTTPS on port 443, destination grants,
private-address refusal, reserved headers, 1 MiB aggregate buffers, deadlines and
20 HTTP calls per invocation. There are at most 16 named secrets; successful reads
are cached per instance. The manifest reserves 20 additional host calls for HTTP
and 16 for secrets, only when the source uses those helpers. Sources using neither
retain their old import lists and 1,024-call budget. The immutable owner matrix,
revision **18**, records the exact permitted imports, including cancellation.

User types/packages named `Falcone` are reserved. Ambient network APIs (`net`,
`net/http`, `java.net`, `HttpClient`), filesystem access, native libraries and
process execution remain unsupported. Response header maps in Go, Java and .NET
retain only the last value for a repeated name (including `Set-Cookie`); use of
multiple values for one response header is not supported by these facades.
No external package, plain HTTP or other
port is added. See [examples/capabilities.go](examples/capabilities.go),
[examples/Capabilities.java](examples/Capabilities.java) and
[examples/capabilities.cs](examples/capabilities.cs) for complete probes.

Focused builder and runtime qualification:

```sh
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging \
  python3 worker/function-builder/qualify.py --backend cluster --overlay \
  --capabilities-only --image ghcr.io/gntik-ai/falcone-function-builder@sha256:ACTUAL_DIGEST \
  --out target/capabilities
```

`capability-measurements.json` records component sizes and build durations against
plain functions with the same toolchain; timings include pod startup and overlay
checker compilation. `builder_capabilities_cluster` in the Rust runtime test uses
that selection and executes it through `cluster_runtime.py` in a restricted pod,
including a local TLS server with a test root. Without `FS_TEST_CLUSTER=1` it prints
an explicit skip. `production_worker_excludes_capability_test_hook` builds the exact
release command from `worker/Containerfile`, checks absence of the fixed test-hook
marker and its presence in the test executable, and rejects default/image features
that enable the hook. The loopback/root override is compiled only for tests or the
existing `qualification-hooks` feature.

Deployment is a draft for administrator approval, with the next builder image in
falcone-staging only; nothing is deployed or queued here. The administrator must
record/pin the newly built image digest and approve owner revision 18. The digest
used for overlay qualification is a baseline image, not the digest of this change.
Falcone still needs its separate language eligibility update for granted hosts and
secrets. Rollback uses the previous builder image and, if needed, a higher matrix
revision restoring the old import policy.

The 30 December staging overlay rehearsal measured these probes against plain
functions returning `42` with the same pinned tools (bytes; whole pod/build seconds):

| Language | Helper component | Plain component | Growth | Build-time difference |
| --- | ---: | ---: | ---: | ---: |
| Go | 483,750 | 475,863 | +7,887 | +1.27 s |
| Java | 13,656,091 | 13,165,007 | +491,084 | −0.08 s |
| .NET | 4,162,568 | 4,092,346 | +70,222 | −2.93 s |

These are probe comparisons, including their response conversion code and noisy
pod/overlay setup time, not a per-function performance guarantee. Exact results
and the baseline image reference are recorded in [issue-566.json](evidence/issue-566.json).

Java helper sources reserve 440,000,000 runtime fuel; plain Java sources retain
220,000,000. HTTP bodies cross the trusted TeaVM bridge as typed arrays in both
directions, without JSON numbers or per-byte Java parsing. Qualification runs
64 KiB UTF-8 and binary request/response bodies with 32 response headers for every
language, using each manifest's own fuel and returning only length/checksum data.
Java also verifies a 1,047,000-byte binary response with 32 headers at 440 million
fuel; the remaining space accommodates headers within the aggregate host limit.
The host's 1 MiB aggregate buffer limit still applies; no smaller facade size limit
is imposed. Builder deadlines, the 18 MiB component ceiling, and the other
languages' fuel budgets are unchanged.
