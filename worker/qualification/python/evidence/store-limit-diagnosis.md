# Issue #510 sandbox-only store-limit diagnosis

Administrator direction: diagnosis only, no pod, no build of a component,
no limit change, no fix and no revision 5. Existing samples were present on
this volume. This evidence is non-production-compatibility-only.

## Checkout limits and error mapping

`worker/src/host/runtime.rs`, `Host::with_limits` sets:

- memory size: `contract.value(Field::GuestMemoryBytes)` bytes; the
  `Host::new` compatibility contract used by the engine test is 268435456
  bytes (256 MiB).
- memories: 1 per store.
- tables: 4 per store.
- table elements: 65536 per table.
- instances: not overridden; pinned Wasmtime 49.0.5 `StoreLimits` defaults
  to 10000. `Host::instances()` delegates to this value.

`worker/src/host/execute.rs` calls `instantiate_in_store`, records the trap
with `note_trap`, then discards its chain and returns
`ExecuteError { code: "instantiation_failed", message: None }`.
`finish` can override this with cancellation, deadline, memory, buffer, fuel,
host-call-budget or uncertain outcomes; otherwise it retains that error.

## Static component inspection

Ran wasm-tools 1.240.0:

```sh
wasm-tools print --skeleton target/python-510/inner.wasm -o target/python-510/inner.skeleton.wat
wasm-tools print --skeleton target/python-510/wrapped-1.wasm -o target/python-510/wrapped.skeleton.wat
```

[store-limit-inspection.json](store-limit-inspection.json) retains binary
hashes, byte sizes, exact memory/table declarations and every core-instance
declaration. Each component contains one defined memory: initial 197 pages
(12910592 bytes), no declared maximum. Each contains two defined tables:
initial 5690 funcref elements with no declared maximum, and initial/maximum
131 funcref elements. Each contains 115 core-instance declarations: 38 module
instantiations and 77 synthetic instances assembled from exports. These are
static declarations, not a measured runtime resource total. The wrapped
component contains the inner; do not add their counts. Imported and aliased
memories/tables are not counted as new definitions.

## Engine diagnostic

The existing ignored test verifies the wrapped sample hash/size, validates
imports and compiles validated component bytes through the trusted compiler.
A temporary diagnostic patch in `worker/src/host/execute.rs` printed every
`trap.chain()` source immediately before the existing error mapping. No
limit, binding, error classification or test budget was changed.

```sh
FS_TEST_NAMESPACE=in-falcone-staging FS_PYTHON_SAMPLE=/workspace/repo/target/python-510/wrapped-1.wasm cargo test --locked -p falcone-serverless-worker --test profile_python_runtime -- --ignored --nocapture
```

The command exited 101; the full captured output is retained in
[store-limit-engine.log](store-limit-engine.log). The temporary diagnostic
print was used and reverted; `git diff -- worker/src` is empty after reversal.
No runtime code change remains. No pod or component build was performed;
trusted compilation of the existing validated sample is part of the requested
engine test. No production or security qualification is claimed.

The full chain has exactly one source:

```text
Python #510 instantiate source[0]: denied import: falcone:host/storage@0.2.0
```

The test failed after 218.13 seconds. The handler was not invoked. This run
fails at the import admission check, before linker instantiation, so it does
not demonstrate a memory, table or instance-limit failure. The harness uses
`Context::default()`, whose grants are empty; `host::import_allowed` requires
a nonempty storage prefix grant for the sample's storage import (and scoped
grants for HTTP, events and workflows). The static owner allowance and runtime
invocation grants are distinct gates. No grant was added to bypass the denial.
No conclusion about successful execution after admission is supported.

Revision 5 remains blocked: no fix was authorized or made. The pending matrix,
disabled Python/security/source-build gates and January date window are unchanged.
Other previously recorded artifact-access/publication blockers remain unresolved.
Live smoke was not attempted because this follow-up explicitly permits sandbox
only and no pod; that restriction is separate from artifact pin readiness.

## Checks for this diagnostic change

- PASS: `cargo fmt --all` and `cargo fmt --all --check`.
- PASS: `cargo clippy --workspace --all-targets --locked -- -D warnings`.
- PASS: `gofmt -w controller` and `gofmt -l controller` (no output).
- PASS: in `controller`, `go vet ./...` and `go test ./...`.
- PASS: `python3 worker/qualification/python/check_sample.py target/python-510/wrapped-1.wasm`
  (metadata compatibility only).
- PASS: `python3 -m unittest discover -s worker/qualification/python -p 'test_*.py'`
  (15 tests, one skipped because actionlint is unavailable).
- FAIL: the requested ignored Python engine diagnostic, with the exact command,
  error chain and output above.

Every check used `FS_TEST_NAMESPACE=in-falcone-staging`. No cluster runtime
check was requested or run under the diagnosis-only authorization.

- PASS: `cargo test --workspace --locked` (exit 0). The default suite leaves
  the operator-only Python runtime test ignored; its explicit diagnostic run
  above failed. Cluster qualification cases remain gated by their existing
  environment switches; this is not passing cluster smoke evidence.
- PASS: `git diff --check` and `git diff --exit-code -- worker/src`.

The requested engine test's scratch cache and the workspace image-context
release-build scratch directory were removed by their cleanup guards; neither
remained under `/tmp` after the runs. No component was rebuilt or republished.
