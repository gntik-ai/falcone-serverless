# Wasmtime 48 long-term engine migration (#572)

The worker and trusted compile child use **48.0.12**, with the former Cargo
features (including call-hook and parallel-compilation), configured limits and
result contract. Engine-default differences are recorded below. Wasmtime's long-term releases are multiples of 12
and receive 24 months of support. The 48 line ends in **August 2028**; 49 is
unmaintained. At every worker release, run #570's
`sh worker/scripts/audit-dependencies.sh` against a fresh advisory database and
select the newest **48.0.x** patch. A different major requires administrator
approval. Do not select a two-month line automatically.

## Differences from 49.0.5

48.0.12 defaults wide arithmetic to disabled, whereas 49.0.5 enabled it.
The compile child, serving engine and matching qualification/test engines explicitly
set `wasm_wide_arithmetic(true)` to preserve acceptance of existing components and
match the validator. The cache configuration identity includes this setting so
entries prepared before this correction are prepared anew. The shared local and
cluster cache qualification validates, compiles and runs a component using
`i64.mul_wide_u`, checking both halves of its result on fresh and cached loads.

Fuel accounting uses the 48.0.12 defaults, including zero fuel per page for
`memory.grow`. A successful grow costs one fuel unit per page less than in
49.0.5. Failed growth does not consume fuel proportional to the requested delta:
the execute-path regression requests 60,000 pages with only 10,000 fuel and
checks that the host limiter still reports `guest_memory_limit_exceeded`, rather
than `fuel_exhausted`.

48.0.12 charges size-dependent bulk-operation fuel **before** the operation.
Consequently a failing large operation can report `fuel_exhausted` instead of
its former trap. For example, out-of-bounds `memory.fill` with length -1 and
1,000,000,000 fuel reported an out-of-bounds memory trap in 49.0.5, but reports
`fuel_exhausted` in 48.0.12. The execute-path regression pins this changed error
class. The same charge-first path applies to memory copy/init and size-dependent
table operations. These are engine differences, not changes to worker error
mapping. Both regressions are selectable by the restricted-pod guest-execute
runner (`failed-grow`, `failed-bulk`) and require new-image cluster qualification.
49's `operator_cost` documentation also explicitly covers constant expressions
evaluated during instantiation; 48's documentation lacks that guarantee. Identical
fuel consumption or exhaustion points across the engines are not promised.

## Lockfile and audit

The supplied offline lockfile resolves Wasmtime/Pulley to 48.0.12, Cranelift to
0.135.12, engine wasm-tools crates to 0.254.2 and object to 0.39.1. The workspace's
independent validation wasmparser 0.258.3 and builder tools stay pinned as before.
Rayon remains exactly **1.12.0**. No unrelated dependency is changed.

`sh worker/scripts/audit-dependencies.sh --offline` passes with cargo-audit
0.22.1, the supplied 1,729-advisory database and 297 locked packages. All 25
Wasmtime exceptions from #570 are removed; none remains unresolved by 48.0.12.
The remaining exceptions are RUSTSEC-2026-0600 (kube-client),
RUSTSEC-2026-0486 (rustix), RUSTSEC-2024-0449 (unsafe-libyaml), expiring
31 January 2027. Offline mode uses `--no-fetch --stale`; default mode still
fetches. An offline pass is not evidence that the database is current at release.

## Cache transition

The cache key includes the engine version and engine configuration. Both now
name 48.0.12; former entries miss and raw validated components compile again.
The real 49.0.5 fixture was saved before the dependency change, without retaining
an old dependency or an authentication key. `code_cache_cases::qualify`, shared
by the local test and the restricted-pod cluster runner, checks the old entry,
a deliberately misindexed old entry, fresh compilation, subsequent reuse and
unchanged output. It never deserializes the old fixture.

The #547 sweeper does **not** remove entries merely because their engine is old.
It removes eligible regular entries only after their source is certainly gone
for `unused_after`, while unused. Former engine entries with a still-present
source remain on the volume; `max_bytes` alone does not make them eligible.
Rollback also prepares components again under the former engine identity.

## Evidence boundary and administrator checklist

Revision 19 changes only the engine field in all five profiles. Revision 18 and
all older fixture revisions remain immutable and schema-valid. Contract hash
inventories are refreshed by `worker/scripts/generate-engine-migration.py`;
historical runtime outcomes and image digests are not recast as new evidence.
The WAS-01 dependency/feature/package guard stays exact.

The checkout initially had no stored builder-produced raw component for Python,
JavaScript, TypeScript, Go, Java or .NET. This change retains one real raw
component for **Go and .NET**, xz -9e compressed in
`worker/tests/fixtures/engine-migration/`, with original source, build request,
49.0.5 manifest, pinned builder image, raw and archive digests, and expected result.
Python, JavaScript, TypeScript and Java have no stored component after applying
the publication size limit; TypeScript shares the JavaScript runtime. Each must
be verified on staging with a Function built before the migration, without a new
build. These were made once with the unchanged published
pre-migration builder, in restricted per-run pods in `in-falcone-staging`; all six
pods, six ConfigMaps and six NetworkPolicies were removed. Installed objects were
untouched. No builder tool or source was overlaid or updated.

`function_builder_runtime::stored_builder_components_survive_engine_move`
embeds the archives and executes each twice through the current validation,
compile-child/cache and host path, without a build or registry. Recorded imports
are checked exactly; the existing strict tests for newly built components remain
unchanged. In particular these older components need not import the newer clock
capability. Raw data is decompressed with bounded size and hash checks; no native
cache is accepted as a component. The tiny synthetic qualification guests are
not substituted for language runtimes.

The administrator must also invoke one pre-existing deployed Function of each
language after staging migration, without rebuilding it. Stored local samples do
not establish that deployment's routing, admission, image or tenant isolation.

Repeat with the new worker/image: WAS-01 restricted-pod qualification; WAS-02
resource/deadline/cancellation and malformed/export/import refusal cases;
compile-cache/parallel compilation quotas and concurrent invocations; capability
and tenant isolation/leakage/recovery; each language's runtime compatibility and
builder HTTP/secrets/clock cases. Re-run first-compile comparisons using identical
raw Python and JavaScript components, machine, profile and thread counts, at least
five runs per engine, and require the new median to be at most 1.15 times the old.
The #568 four-thread development medians (5.660 s Python, 7.369 s JavaScript) are
reference values only. Record component hashes, binary hashes and all runs.

The shared cluster API was successfully read in `in-falcone-staging`; it is not
missing. Image qualification needs a newly built 48.0.12 worker image; the installed
49.0.5 image cannot establish it. Use `FS_TEST_CLUSTER=1`,
`FS_TEST_NAMESPACE_MODE=shared`, `FS_TEST_NAMESPACE=in-falcone-staging`, and the
new pinned `FS_TEST_WAS02_IMAGE` / `FS_TEST_WAS01_IMAGE` as appropriate. All test
objects must have per-run names and `falcone.test/run`; never alter installed
objects or create/delete this shared namespace.

No release or deployment is started or queued. After #570 and before the extra
packages builder: Falcone first accepts revision 19, then the administrator moves
worker and builder to staging together. Falcone must dispatch execution projections
with the actual 48.0.12 engine identity even for an older raw component; the
worker still refuses an engine-version mismatch. Record merge commit and both image
digests. The first preparation is slower because components compile again.
Rollback publishes revision-18 content under a higher matrix revision; Falcone
accepts it before the former worker/builder images return.

## Baseline

The reported varying main failure is
`workspace_secrets::no_value_reaches_the_cache_settings_metrics_or_output_of_the_worker`.
The permitted pre-change `cargo test --workspace --locked --offline --
--test-threads=2` ran with a 60-second timeout. It reached `execute_api_local`
without any failed test and timed out; it did not reproduce or disprove the
reported failure. No full-suite pass is claimed; platform checks run that suite.

The named `workspace_secrets` case also passed with the saved, pre-change
49.0.5 worker/compile-child/test binaries (0.18 s), and with the current 48.0.12
build through Cargo (0.26 s). The baseline run temporarily selected only those
trusted build outputs and restored the current outputs before continuing;
Cargo.toml/Cargo.lock were not reverted and 49.0.5 is not a dependency. Thus the
reported varying main failure is **not reproduced before or after** this change.


## Focused local qualification

The new engine passed the following cases with at most two test workers. Configured
ceilings and error codes were not changed to make tests pass. Wide arithmetic is
explicitly enabled to preserve former acceptance; fuel differences are listed above.

| Cases | Result |
| --- | --- |
| Matrix revision/history/generation (17), JavaScript profile (26), WAS-01 harness/report (66), static guards (5) | PASS |
| Stored builder components: Go and .NET; two calls each, no rebuild (the earlier six-language PASS is historical; four archives were subsequently omitted) | PASS |
| Prepared cache, including old 49.0.5 entry, wide arithmetic and serial/parallel results/logs/errors (9) | PASS |
| Artifact validation (20), cache identity logic (24), guest execution (43), limits/cancellation (14) | PASS |
| Capability invocations (32), RC 2 component boundaries/isolation/recovery (5) | PASS |
| Go profile (9), .NET profile (4), execution API contract fixtures (37), API unit cases (14), live wrong-engine refusal (1) | PASS |
| Audit-wrapper option/version/exception/expiry regression tests (6); real offline audit | PASS |
| Measurement supervisor/comparison regressions (9); Python sample inventories (9); builder inventory (1); alpha proof unit fixtures (5) | PASS |
| Workspace Clippy, all targets, locked, `-D warnings`; Rust formatting; Go formatting and vet | PASS |

The unchanged `production_worker_excludes_capability_test_hook` case starts a
separate full release build; it was stopped and deferred to platform checks.
Complete Rust and Go suites are also deferred as instructed. No complete-suite
or new-image qualification pass is claimed. R3 second review and explicit
operator approval remain required before adoption.


## Paired first-compile measurements

[All 60 runs](../../../worker/qualification/parallel-compile/engine-48-measurements.jsonl)
and [provenance](../../../worker/qualification/parallel-compile/engine-48-provenance.json)
record the same-machine comparison, five fresh children per engine/language/thread
count. The measured 48.0.12 engine settings are the shipped settings: the temporary
per-page memory.grow fuel override has been removed. Both binaries use the development profile with dependencies optimized at
level 2, the same Rust toolchain/features, identical frozen component bytes and
the unchanged 120 aggregate CPU-second, 4 GiB address-space and 300 second wall
ceilings. No build or other benchmark overlapped these measurements. The sandbox
has a two-CPU quota (`cpu.max = 200000 100000`); the #568 four-CPU medians are
reference values only. Engines alternate within each group. Four-thread groups
ran first, followed by one- and two-thread groups. This measures fresh compile
children, including input transfer and output writing, not deployed first-call
latency or readiness.

| Language | Threads | 49.0.5 median s | 48.0.12 median s | Change | Result |
| --- | --- | --- | --- | --- | --- |
| python | 1 | 20.377 | 20.820 | +2.2% | PASS |
| python | 2 | 10.189 | 10.793 | +5.9% | PASS |
| python | 4 | 13.410 | 12.349 | -7.9% | PASS |
| javascript | 1 | 27.772 | 25.143 | -9.5% | PASS |
| javascript | 2 | 16.301 | 15.870 | -2.6% | PASS |
| javascript | 4 | 19.917 | 18.296 | -8.1% | PASS |

All children succeeded and every new median is within the 15% ceiling. Python's
one- and two-thread medians are 2.2% and 5.9% slower; its four-thread median and
all JavaScript medians are faster. These differences are recorded without
changing compilation settings, thread counts, limits or test expectations.
Native output hashes differ between engine versions as expected; this is not a
component result comparison or grounds for reusing an old prepared entry.
The stored Go/.NET execution regression separately verifies actual results;
the administrator verifies the omitted languages on staging.

## Publication-size review correction

Stored archives are now xz -9e, with only Go and .NET retained. Python,
JavaScript, TypeScript and Java require the administrator's pre-existing Function
verification on staging. The earlier six-language run is historical; the retained regression covers two
languages, as listed in the qualification table. Benchmark inputs must be retained
externally with the recorded digests.
