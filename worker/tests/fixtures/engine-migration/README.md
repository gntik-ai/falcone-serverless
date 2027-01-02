# Former engine cache fixture (#572)

`worker/src/qualification/execute_fixtures/wasmtime-49.0.5.cache` was prepared before changing Cargo.toml or Cargo.lock,
using `Cache::compile(CONTRACT_VERSION, handler.wasm, ...)` and the existing
49.0.5 development compile child on x86_64 Linux. The source is the repository's
449-byte `worker/src/qualification/execute_fixtures/handler.wasm`, SHA-256
`8ee3cff021874ec3377149fb1383b1c2ff05364eba37ccacbdfb7aa6027c87ab`.
The compile child SHA-256 was
`e11488e3d7c95113b1155c536048ab17bf5429a5eeece36e0507bdd1225efabc`.
No cache authentication key is stored. Process-local authority intentionally
expires when its owner exits. The test only reads the old manifest; only newly
compiled and authenticated current-engine output can reach deserialization.

The shared `code_cache_cases` test checks the former filename and a deliberately
misindexed current filename, a fresh preparation and a subsequent cache hit,
unchanged execution, and preservation of the former file. It is also embedded in
the restricted-pod compile-cache qualification runner.

# Stored language components

The two `.wasm.xz` archives are raw Wasm components from the unchanged published
49.0.5-profile builder image pinned in `provenance.json`. They were built once in
restricted, run-owned staging test pods, without overlaying this checkout's
builder or changing its tool pins. The build request and exact source for each
are retained under `sources/`. Build manifests intentionally still name 49.0.5;
these are historical inputs, not pins of the migrated worker.

`provenance.json` records raw sizes/digests, archive hashes, manifests, compiler
identity and tool versions. `cases.json` records deterministic expected results.
`store-engine-components.py` generates the archives with xz -9e (Python lzma preset 9/extreme) and
checks that the original builder manifest identifies 49.0.5. Its `--check` verifies archive hashes, raw components and case coverage. No builder,
registry or source compilation is used by the regression test:

```sh
cargo test -p falcone-serverless-worker --test function_builder_runtime --locked \
  stored_builder_components_survive_engine_move -- --exact --test-threads=1
```

The test validates/decompresses one component at a time, compiles its raw bytes
with the new trusted child, verifies its recorded imports and executes it twice
with fresh invocation state and the original fuel/host-call budgets. It does not
require newer optional imports such as the clock. All existing exact import tests
for newly built components remain in place. Go and .NET are covered. Python, JavaScript, TypeScript and Java have no stored
component: the publication size limit excludes them (TypeScript shares the
JavaScript runtime). The administrator must verify each with a Function built
before the migration on staging, without rebuilding.

Materialize the retained Go/.NET raw inputs without rebuilding (Python and
JavaScript benchmark inputs must be retained externally with their recorded
digests):

```sh
python3 worker/tests/fixtures/engine-migration/unpack.py --all /tmp/engine-components
```

The unpacker verifies compressed/raw hashes, the raw component header and the
recorded size, bounded by the unchanged 18 MiB ceiling. Stored sample execution
does not qualify a deployed worker image or replace the administrator's check of
pre-existing staging Functions.
