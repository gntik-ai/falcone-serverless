# .NET Wasm qualification (WAS-03)

`dotnet-wasi-v1` ships **disabled**, with no runtime evidence. Nothing in this
change authorizes production enablement. Preview NativeAOT-LLVM may retain WASI
imports; that is a qualification failure, not a reason to expand `validate.rs`.
The final component must import only the explicitly enumerated
`falcone:host/*@0.2.0` interfaces in `manifest.toml` and export the handler.

The operator's 2026-11-19 pins live in
`worker/qualification/dotnet/versions.toml`; the matrix and schema carry identical
pins. SDK 10.0.403 contains runtime 10.0.14. WASI SDK is exactly 29.0.
`dotnet-experimental` is provenance only, never a build-time source. The offline
catalogue contains only the four digest-pinned NuGet packages. Missing transitive
packages fail qualification; do not resolve them from a live feed or install them
in the maker sandbox.

`Handler.cs` implements `handle(params) -> result` against the generated function
world bindings. It dispatches the three representative JSON envelopes from
`workloads/`. SHA-256 uses the example's managed FIPS 180-4 implementation,
`ManagedSha256.cs`, to avoid a native crypto dependency. The evidence bundle records
`sha256Implementation = "managed-example"`; the runtime suite compares actual JSON
results against each committed expected result, including the SHA-256 vector.
The sample binding layout follows the upstream
[componentize-dotnet export convention](https://github.com/bytecodealliance/componentize-dotnet#exporting-an-implementation).

Profile limits and stable diagnostics:

| Construct | Diagnostic |
| --- | --- |
| P/Invoke (`DllImport`, `LibraryImport`), native libraries | `WASM-NATIVE-LIBRARY` |
| `System.Diagnostics.Process.Start`, process/thread spawning | `WASM-PROCESS-SPAWN` |
| NuGet package/version outside the exact catalogue | `WASM-PACKAGE-NOT-IN-CATALOGUE` |
| Runtime reflection emit (`System.Reflection.Emit`) | `WASM-UNSUPPORTED-API` |
| NativeAOT trimming warning (treated as an error) | `WASM-UNSUPPORTED-API` |
| `System.Net.Sockets` | `WASM-UNSUPPORTED-API` |
| Install/lifecycle hooks | `WASM-INSTALL-HOOK` |
| GPU access | `WASM-GPU` |

No dynamic loading, hooks, native code, socket access or runtime emit is supported.
The qualification preflight checks committed fixtures only; it is deliberately not
a general C# parser or an admission policy for arbitrary tenant projects. Production
admission remains blocked by the disabled profile. Diagnostics identify the
construct and source location, without echoing source text or tenant data.
Host memory, fuel, wall-clock and capability byte ceilings remain authoritative;
these examples receive no host capability grants.

Operator procedure, inside the trusted compiler image only:

```sh
export FS_TRUSTED_COMPILER_IMAGE=1
export FS_TOOLCHAIN_CACHE=/opt/falcone-toolchain-cache
export FS_PROFILE_COMPONENTS=/work/new-dotnet-components
export TMPDIR=/work/scratch
cargo test --locked -p falcone-serverless-worker --test profile_dotnet_runtime -- --ignored --exact offline_build --nocapture
```

Populate the cache out of band with the archive basenames in `versions.toml`.
The build verifies every digest before extracting or executing anything. It starts
with empty home/NuGet directories, a local-only `nuget.config`, the pinned
`WASI_SDK_PATH`, and a fresh network namespace. A denied `unshare --net`, missing
artifact, digest mismatch, compiler error or unexpected component import fails
closed. No toolchain is installed or fetched by this procedure. Temporary build
files are removed on success and failure; outputs are published only after checks
pass. The build never edits the matrix or posts evidence.

The bundle includes inputs, expected results, the runtime executable, compiler
child and `SHA256SUMS`. Package it in the trusted restricted qualification image
with `bin/profile-dotnet-runtime` and `bin/artifact-compile-child` under
`/usr/local/bin` and the bundle at
`/opt/falcone-toolchain-cache/profile-dotnet`. Run the identical workload/import
checks in the shared cluster using `cluster_profile_dotnet`, opted in with
`FS_TEST_CLUSTER`, `FS_TOOLCHAIN_CACHE` and a digest-pinned
`FS_TEST_WAS02_IMAGE`. The common namespace harness honors
`FS_TEST_NAMESPACE_MODE=shared` with `FS_TEST_NAMESPACE=in-falcone-staging`, per-run
names/labels and cleanup; default create mode fails before mutation when namespace
creation is denied. Without the gates the suite explicitly reports SKIPPED.

Record the immutable artifact ID, SHA-256, imports, workload results, managed hash
implementation and restricted-pod results on #317. Any failure leaves the profile
disabled. Production enablement requires a separate evidence-backed matrix change
and the matrix's compatibility, adversarial, leakage and crash-recovery evidence.
No build, cluster result or artifact evidence is claimed by this commit.
