# Parallel compiler qualification (#568)

The measurements below are historical evidence for Wasmtime 49.0.5. The
[48.0.12 migration](../../../docs/qualification/rc2/engine-48.md) has separate
paired measurements and deliberately prepares former-engine cache entries anew.

The `compile-cache-qualification` runner includes the shared
`parallel_compile_cases.rs` cases: four-thread aggregate CPU, address-space,
deadline and active cancellation enforcement, reap/recovery, unchanged cache
keys, and 100 calls of another prepared Function with a 250 ms deadline during a
four-thread compilation. The existing `cluster_code_cache` harness runs this
runner in a restricted pod with a real two-CPU quota. Select shared namespace mode
on clusters where the test identity cannot create namespaces:

```sh
FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared \
FS_TEST_NAMESPACE=in-falcone-staging \
FS_TEST_WAS02_IMAGE='<worker-image>@sha256:<digest>' \
cargo test -p falcone-serverless-worker --test cluster_code_cache \
  cluster_parallel_compile_quotas --locked -- --test-threads=1 --nocapture
```

The image must contain the newly built worker and qualification runner. An older
staging image cannot qualify this change. The harness owns only its labelled run
objects and cleans them up. An unset `FS_TEST_CLUSTER` explicitly skips execution.

For representative Python and JavaScript components, run the following on the
same machine, without overlapping builds or benchmarks:

```sh
python3 worker/qualification/parallel-compile/measure.py \
  --child target/release/artifact-compile-child \
  --python /path/to/python-component.wasm \
  --javascript /path/to/javascript-component.wasm
```

The script performs three fresh child processes for each of 1, 2 and 4 threads,
with the existing 120 aggregate CPU-second, 4 GiB address-space and 300 second
wall-clock ceilings. It emits JSON lines with source digest/size, elapsed time,
user plus system CPU time, peak RSS (Linux `wait4`, KiB), sampled peak virtual
address space, and the compiled output hash. It never instantiates the component,
prints its bytes or uses tenant credentials. Byte equality is reported as diagnostic evidence only (BYTES-1); a failed child
fails the comparison, including when every failed child emitted identical empty output.
Failures retain their exit status, CPU and peak-memory measurements, even if the
child dies before reading the whole input. Per-thread distinct-output counts
distinguish serial instability from differences between thread counts.
Keep evidence in the change review;
do not call small synthetic fixtures Python or JavaScript benchmarks.

The measurement supervisor has focused real-process tests:

```sh
python3 -m unittest discover -s worker/qualification/parallel-compile -p 'test_measure.py' -v
```

## Compatibility and qualification scope (BYTES-1)

Pinned Wasmtime 49.0.5 produced two metadata encodings even across serial
compiles of `handler-wrapper.wasm`, before parallel code generation; the saved
[reproducibility.json](reproducibility.json) records this finding.
Under administrator decision BYTES-1, output byte equality is not required: the
cache identity uses the source digest and engine settings, excludes the thread
count, and the shared qualification compares independently compiled one- and
four-thread components' results, log records and errors.

Former trusted entries remain compatible: scheduling does not change the pinned
engine version, code-generation settings, cache key, or authentication boundary.
No Wasmtime dependency patch or serialized-metadata rewriting is introduced.
The behavioral test also changes the thread count on a live cache owner and
verifies reuse without another child. Separate cache directories force actual
one- and four-thread compilation for the behavior comparison, covering successful
results, both handler error variants, a trap, and successful and failing calls
with log records, including structured fields.

Production `RLIMIT_CPU` and `RLIMIT_AS` remain unchanged. The representative
samples below fit their ceilings. Existing cgroup unit tests cover v1/v2 quota
parsing, hierarchy, 0.5/2/unlimited/unreadable limits, and the maximum automatic
count. Priority 10 does not reserve CPU under quota; the saved real-quota
invocation measurements below cover this independently of priority.

Cluster qualification with a newly built worker image: **not measured on a
cluster**. The administrator owns this verification after merge; the prior
transferred-binary measurements below are retained with their limitations and
existing digests unchanged.

No deployment is started or queued. After review and explicit operator approval,
staging-only rollout is coordinated through a separate falcone-charts change.
Rollback selects `compile_threads = 1` or the former worker image.

## Baseline status

The known varying baseline failure is
`workspace_secrets::no_value_reaches_the_cache_settings_metrics_or_output_of_the_worker`
(previously reported as "the worker never listened" in #566).
The supplied pre-change suite log ends without a named failed test or final
exit status, so it does not establish that this test failed in this checkout.
After this change the test passed individually in the initial implementation
and both continuations, including the final BYTES-1 check. The earlier permitted diagnostic workspace command timed out
while building, before any test ran; no full-suite pass or fixed baseline is
claimed. Full workspace execution is left to platform checks.

The final BYTES-1 continuation passed the eight `code_cache` cases (including
independent serial/parallel execution and the shared four-thread limit and
concurrent-invocation runner), all twenty `artifact_validation` cases, the exact
WAS-01 feature inventory, cgroup discovery and quota unit tests, version-2/3
configuration validation, explicit Rayon pool sizing and the serving-engine
parallel-compilation guard. The measurement supervisor's five tests also passed;
its exit status now rejects failed compiles while reporting byte differences
only as diagnostic evidence. Formatting and workspace Clippy with `-D warnings`
passed. No new cluster measurement or image digest is claimed.

## Local fixture smoke measurements

These are **not language-runtime acceptance measurements**. On the same two-CPU
sandbox, the debug compile child prepared the 594-byte `handler-wrapper.wasm`
fixture three times per count. No build overlapped these measurements. Values
are seconds and KiB; virtual memory is sampled every 2 ms and may miss a peak.
The address-space ceiling remains 4 GiB; this small fixture alone does not
establish headroom for Python or JavaScript.

| Threads | Run | Wall seconds | CPU seconds | Peak RSS KiB | Sampled peak address space KiB |
| --- | --- | --- | --- | --- | --- |
| 1 | 1 | 0.004158 | 0.004061 | 17360 | 20596 |
| 1 | 2 | 0.003911 | 0.003756 | 18060 | 20596 |
| 1 | 3 | 0.003813 | 0.003654 | 18132 | 20596 |
| 2 | 1 | 0.003692 | 0.004733 | 18132 | 22776 |
| 2 | 2 | 0.003803 | 0.004744 | 18132 | 22776 |
| 2 | 3 | 0.003983 | 0.005061 | 18132 | 22776 |
| 4 | 1 | 0.003852 | 0.006146 | 18132 | 27040 |
| 4 | 2 | 0.003906 | 0.006631 | 18132 | 27044 |
| 4 | 3 | 0.003535 | 0.005900 | 18132 | 27040 |

## Representative runtime comparison (2027-01-02)

[provenance.json](provenance.json) records the exact source and executable hashes,
trusted builder image, component digests and sizes. The Python source is the
repository's `profiles/python/examples/json-transform/handler.py`; the synthetic
JavaScript source is [javascript.js](javascript.js). Both were built with the
existing builder's `build --language <language> --in <input> --out <output>`
protocol and a version-1 request naming `main` and hashing the exact source. No
tenant component or credential was used. CPython 3.14.0/componentize-py 0.25.1
and the pinned StarlingMonkey toolchain carry their full runtime payloads.

The full comparison ran sequentially in one restricted, read-only-root, arbitrary
non-root UID test pod in `in-falcone-staging`, on the same node, with
`cpu.max = 400000 100000`. There were no overlapping builds or benchmarks.
The binaries use the development profile with dependencies optimized at level 2;
these are not production release-image or deployed first-call measurements.
The pinned builder image hosted freshly built, hash-recorded worker binaries
copied into an emptyDir; a newly published worker image is still unqualified.

[measurements-four-cpu.jsonl](measurements-four-cpu.jsonl) retains all three runs
per thread count, including wall time, aggregate CPU time, peak RSS, sampled peak
virtual memory and complete output hashes. The table shows median times and the
highest memory measurement across the three runs (KiB).

| Runtime | Threads | Median wall s | Median CPU s | Highest RSS KiB | Highest sampled virtual KiB |
| --- | --- | --- | --- | --- | --- |
| python | 1 | 19.734 | 19.729 | 341840 | 382464 |
| python | 2 | 10.392 | 20.501 | 376740 | 507740 |
| python | 4 | 5.660 | 21.388 | 425248 | 678024 |
| javascript | 1 | 23.213 | 23.208 | 357840 | 383028 |
| javascript | 2 | 12.853 | 25.405 | 388280 | 530400 |
| javascript | 4 | 7.369 | 27.293 | 561588 | 683468 |

All individual runs (seconds and KiB):

| Runtime | Threads | Run | Wall s | CPU s | Peak RSS KiB | Sampled peak virtual KiB |
| --- | --- | --- | --- | --- | --- | --- |
| python | 1 | 1 | 19.442 | 19.436 | 337196 | 378364 |
| python | 1 | 2 | 20.167 | 20.161 | 336020 | 378364 |
| python | 1 | 3 | 19.734 | 19.729 | 341840 | 382464 |
| python | 2 | 1 | 10.624 | 20.510 | 374480 | 476892 |
| python | 2 | 2 | 10.392 | 20.501 | 376056 | 507740 |
| python | 2 | 3 | 10.314 | 20.327 | 376740 | 442964 |
| python | 4 | 1 | 5.660 | 21.506 | 425248 | 627760 |
| python | 4 | 2 | 5.625 | 21.388 | 421688 | 649520 |
| python | 4 | 3 | 5.683 | 21.242 | 414680 | 678024 |
| javascript | 1 | 1 | 22.920 | 22.916 | 357840 | 383028 |
| javascript | 1 | 2 | 23.213 | 23.208 | 357512 | 383028 |
| javascript | 1 | 3 | 24.882 | 24.872 | 357632 | 383028 |
| javascript | 2 | 1 | 13.096 | 25.909 | 388280 | 477096 |
| javascript | 2 | 2 | 12.853 | 25.386 | 377608 | 530400 |
| javascript | 2 | 3 | 12.832 | 25.405 | 372552 | 470960 |
| javascript | 4 | 1 | 7.082 | 26.827 | 561588 | 683468 |
| javascript | 4 | 2 | 7.369 | 28.248 | 496320 | 658508 |
| javascript | 4 | 3 | 8.737 | 27.293 | 408084 | 607960 |

All 18 compiles succeeded under the unchanged **120 aggregate CPU-second, 4 GiB
address-space and 300 second deadline** budgets. The highest sampled virtual
size was 683,468 KiB; the highest aggregate CPU time was 28.248 seconds.
No limit increase is made. Each runtime produced identical output bytes in all
nine compiles, including 1 versus 4 threads. The smaller multi-export fixture's
known metadata instability is covered by the BYTES-1 decision above.

The **under-five-second first-call target is not established**: the four-thread
compile alone exceeded it in this development build. Timing encloses component
transfer to stdin, engine/pool setup, Wasmtime `precompile_component`, and writing
the serialized output. It excludes mirror downloads, admission, cache publication
and guest invocation, so those cannot explain the measured compile duration.
Further work needs production release-image measurements and profiling of
Wasmtime translation/code generation and serialization; no per-phase profile
was collected here. Additional compiler-option or engine changes must preserve
the cache contract and receive their own review.

### Allocator comparison

The initial implementation fixed `MALLOC_ARENA_MAX=1` even with four compiler
threads. [measurements-two-cpu-one-arena.jsonl](measurements-two-cpu-one-arena.jsonl)
records its full three-run comparison in the local two-CPU quota. Four-thread
median wall times were 26.684 seconds (Python) and 20.773 seconds (JavaScript),
worse than two threads. A same-machine, same-quota one-run diagnostic with four
arenas is retained in [four-arena-probe.jsonl](four-arena-probe.jsonl): Python
fell to 10.557 seconds and JavaScript to 15.103 seconds; output hashes matched
the original matrix. The probe's virtual peaks were 647,736 and 678,160 KiB.
This motivated bounding glibc arenas to the explicit pool size, retaining one
arena for the serial rollback. The complete four-CPU matrix above qualifies the
final allocator setting, without raising either resource ceiling.

## Restricted-pod quota qualification

[cluster-results.json](cluster-results.json) records the shared qualification
runner's results under three actual container configurations in
`in-falcone-staging`. Each pod used the restricted posture described above and
only this run's labelled objects. The runner validated automatic sizing, then
explicitly used four compile threads for aggregate CPU, address-space, deadline,
active cancellation, reaping/recovery, and cache-key cases. It executed 100 calls
of another prepared Function during compilation with a 250 ms deadline.

| Container CPU limit | Automatic threads | Highest call seconds | Result |
| --- | --- | --- | --- |
| 500m | 1 | 0.065810 | passed |
| 2 | 2 | 0.033644 | passed |
| none | 1 | 0.000538 | passed |

These runs exercised the same `parallel_compile_cases.rs` runner as the opt-in
cluster harness. They did not deploy or modify the staging worker pools. They
qualify the hash-recorded binaries, while the image-based acceptance command at
the top still requires the eventual worker image digest.

All four run-owned pods (the benchmark pod and three quota cases) were deleted.
A label-scoped namespace check confirmed that none remained; no namespace,
installed worker, Secret or unrelated object was changed.


## Long-term engine comparison (#572)

The stored Go/.NET components carry pre-migration 49.0.5 builder manifests.
Python and JavaScript benchmark inputs were omitted to meet the publication size
limit (as were TypeScript and Java compatibility inputs). The administrator must
retain the original Python/JavaScript raw components matching the digests in
`engine-48-provenance.json` under `/tmp/engine-components` before repeating:

```sh
python3 worker/qualification/parallel-compile/compare_engines.py \
  --baseline-child /path/to/49.0.5/artifact-compile-child \
  --current-child /path/to/48.0.12/artifact-compile-child \
  --python /tmp/engine-components/python.wasm \
  --javascript /tmp/engine-components/javascript.wasm --runs 5 --threads 1 2 4
```

Build both trusted children on the same machine with the same profile and
features. Do not retain 49.0.5 as a dependency of the migrated workspace. The
comparison alternates engines, uses identical bytes, thread counts and unchanged
resource ceilings, and fails if any child fails, produces empty output, or a
new median exceeds 1.15 times its paired baseline. Output equality across engine
versions is not required: each engine has a separate cache identity. Record the
build profile with the binary/source hashes and complete emitted JSON lines.
See [the migration evidence](../../../docs/qualification/rc2/engine-48.md).
