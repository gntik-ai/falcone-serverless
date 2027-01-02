# Worker runtime configuration

Contract version: v1

This closed TOML contract provides `ctr-worker-runtime-config` for the Wasm worker,
chart and controller. Adding a field requires v2. Unknown keys are rejected at every
level. No runtime consumer, server, engine or cluster operation is implemented here.

## Fields

Names containing a dot refer to fields in the `[egress]` TOML table. `required`
means the field must be supplied; `none` means there is no default. All other
fields can be omitted, including the entire egress table. Pool identity and
Falcone endpoints must be nonempty. Pool identity is a Falcone-assigned opaque
identifier, not authorization derived from guest fields or Kubernetes labels.

| name | type | unit | default | required |
| --- | --- | --- | --- | --- |
| version | u32 | none | 1 | false |
| listen_port | u16 | port | 8080 | false |
| metrics_port | u16 | port | 9090 | false |
| probe_port | u16 | port | 8081 | false |
| startup_probe_path | string | path | /startupz | false |
| readiness_probe_path | string | path | /readyz | false |
| pool_id | string | none | none | true |
| concurrency | u32 | invocations/replica | 1 | false |
| default_wall_clock_ms | u64 | ms | 30000 | false |
| max_wall_clock_ms | u64 | ms | 300000 | false |
| default_memory_bytes | u64 | bytes | 134217728 | false |
| max_memory_bytes | u64 | bytes | 536870912 | false |
| drain_ms | u64 | ms | 30000 | false |
| cancel_reserve_ms | u64 | ms | 5000 | false |
| checkpoint_reserve_ms | u64 | ms | 10000 | false |
| kill_grace_ms | u64 | ms | 5000 | false |
| cache_path | string | path | /var/cache/falcone-worker | false |
| egress.resolver | string | path | /etc/resolv.conf | false |
| egress.allow_list | array<string> | URL origin | [] | false |
| falcone_api_endpoint | string | URL | none | true |
| falcone_dispatcher_endpoint | string | URL | none | true |
| dispatcher_key_path | string | path | /var/run/falcone/dispatcher-keys | false |

Each default budget must be at or below its configured maximum. The sum of
`cancel_reserve_ms`, `checkpoint_reserve_ms` and `kill_grace_ms` must be at or
below `drain_ms`, without overflow. The deployment's termination grace period
must be at least the drain budget; chart enforcement belongs to OPS-01/RUN-02.
Budget defaults are conservative contract values; runtime enforcement belongs
to RUN-02. Concurrency 1 is the initial default consistent with fresh guest state
(FR-RUN-05, design:116,332), not a measured capacity claim.

Egress defaults to deny-all. The resolver path identifies the pod's resolv.conf
as the nameserver source; the loader does not open it or perform DNS lookups.
Allow-list entries identify permitted HTTP(S) URL origins. Destination checks
are always on: private, link-local and metadata destinations are blocked;
redirects are returned without following them and DNS answers are pinned against rebinding.
There is no v1 switch to disable any of these checks. Enforcement belongs to
SEC-03/RUN-02, and is not provided by this parser.

Only the dispatcher verification-key mount path is configured, never a key,
execution token or standing credential value. The loader neither opens that
path nor creates or opens the cache path. Service identity and token format
belong to SEC-01.t1. Credentials remain in the host binding layer.

## Restricted pod posture

These deployment requirements are fixed, not configurable TOML fields.
`runAsNonRoot=true` requires arbitrary non-root UID compatibility; there is no
fixed `runAsUser`. The writable cache is a dedicated volume under the otherwise
read-only root filesystem. Worker service accounts have no automatic API token.

| requirement | required value |
| --- | --- |
| readOnlyRootFilesystem | true |
| runAsNonRoot | true |
| allowPrivilegeEscalation | false |
| capabilities.drop | ALL |
| seccompProfile | RuntimeDefault |
| automountServiceAccountToken | false |
| standingFalconeCredential | none |

## Canonical example

`--check-config PATH` parses and validates the file and prints the effective
configuration as JSON. Errors go to stderr with a nonzero exit code. It runs no
guest, starts no server, contacts no endpoint and accesses no cluster.

```toml
version = 1
listen_port = 8080
metrics_port = 9090
probe_port = 8081
startup_probe_path = "/startupz"
readiness_probe_path = "/readyz"
pool_id = "tenant-a-interactive"
concurrency = 1
default_wall_clock_ms = 30000
max_wall_clock_ms = 300000
default_memory_bytes = 134217728
max_memory_bytes = 536870912
drain_ms = 30000
cancel_reserve_ms = 5000
checkpoint_reserve_ms = 10000
kill_grace_ms = 5000
cache_path = "/var/cache/falcone-worker"
falcone_api_endpoint = "https://falcone.example.test/api"
falcone_dispatcher_endpoint = "https://dispatcher.example.test"
dispatcher_key_path = "/var/run/falcone/dispatcher-keys"

[egress]
resolver = "/etc/resolv.conf"
allow_list = []
```

## Design basis

Current snapshot citations in `docs/falcone-serverless-design.md`:
FR-RUN-01 at line 112; bounded probes/drain at line 115 (FR-RUN-04);
arbitrary-UID restricted posture and no automatic API token at lines 159,312
(FR-SEC-03 and deployment authority); destination policy at line 162
(FR-SEC-06); allow-listed HTTP, redirects and rebinding checks at line 351;
host-held credentials at line 356. Proposed ADRs 0004–0007 provide context,
without changing their approval status. R3 requires a second reviewer and
operator approval before merge (`AGENTS.md:34`).

### Compiled-code cache kill switch

Setting `FS_CODE_CACHE_DISABLED` in the worker's trusted startup environment (any
value, including an empty value) disables cache reads and publication. Background
preparation scans are skipped; invocation-driven compilations still use the shared queue. Every
load still validates the raw component, checks its revision digest and declared
imports, and compiles through the bounded trusted child. Native tenant inputs
and attachments remain rejected unconditionally. Unset the variable and restart
the worker to restore reuse. The setting is never read from guest environment.

Cache authority is process-local as specified in ADR 0013: the manifest records
`falcone-artifact-compile-child` as producer, and only successful bounded child
output receives an owner MAC. A restart invalidates that authority. Rejected
entries produce a fixed `compiled_code_cache_rejected reason=...` diagnostic and
are recompiled from raw Wasm. Missing entries are ordinary misses. This does not
introduce a persistent or cross-worker cache or trust tenant attestations.

## Version 3 job policy

Version 3 extends version 2 with required `job_profiles`. Versions 1 and 2 remain
closed and cannot admit jobs. Every profile entry uses the exact pinned
`name@version`; both runtime modes are required. Each `max_runtime` is an integer
in milliseconds in `1..=2592000000` (thirty days). Missing, zero, negative,
noninteger and unbounded values are rejected. There is no unlimited sentinel or
fallback profile. Interactive budgets retain their existing semantics.

    # In a version = 3 configuration, alongside the required v2 fields:
    [job_profiles."python@1".wasm]
    max_runtime = 3600000
    [job_profiles."python@1".oci]
    max_runtime = 7200000

The chart must project version 3 and these profile policies before enabling job
dispatch (integration owned by gntik-ai/falcone-charts). OCI shim configuration
uses the same closed profile policy; see `oci-shim-config.md`.

## Version 2 artifact verification policy

Version 2 and 3 additionally accept `artifact_trust_roots_path` (string, nonempty;
optional, default `/etc/falcone/artifact-trust-roots`). Version 1 rejects this
field and uses the default path. This directory contains operator-managed public
verification roots, must be mounted read-only and must be separate from tenant
artifact storage. No private signing keys belong in worker configuration. The
worker fails closed when evidence or a trusted root is unavailable; there is no
unsigned execution switch. See the [artifact authentication wire format](worker-execution-api/execution-api-v1.md#function-artifact-authentication).

## Removal of prepared components (#545, #547)

Versions 2 and 3 additionally accept the following optional non-negative integers. Version 1
rejects them and uses the defaults.

| key | unit | default | meaning |
| --- | --- | --- | --- |
| cache_unused_after_ms | ms | 3600000 | A prepared component is removed once its source has been gone from `artifact_path` this long. `0` switches this off. |
| cache_max_bytes | bytes | 0 | Size limit of the compiled code cache. `0` sets none. |
| memory_cache_count | entries | 16 | Maximum retained in-memory components. `0` disables retention and restores the full loading path. |
| memory_cache_bytes | bytes | 134217728 | Maximum charge for retained compiled code and metadata. `0` disables retention. Reserve this memory in addition to worker, compiler and concurrent guest-store budgets; see the [memory reservation](worker-execution-api/execution-api-v1.md#process-local-loaded-component-retention-rc-1). |

A source is gone only when `artifact_path` is a readable directory without
`<hex digest>.wasm`. A component that is still in the directory, whether active,
pinned or retained, is never removed, and neither is one that is running or being
compiled. Components that are due are removed longest unused first.
`cache_max_bytes` never shortens `cache_unused_after_ms` and never removes anything
while that is `0`. Because every due component is removed in any case, the limit
removes nothing more: when the cache stays above it, the worker logs
`compiled_code_cache_over_limit` once until the size is back within it. Only regular
files named like cache entries directly in `cache_path` are removed. The time
counts from when the running worker first sees the source gone. A failed removal
is logged once as `compiled_code_cache_removal_failed` and retried. Setting
`cache_unused_after_ms` to `0` switches removal off. The check runs about once a
second, between compilations, also while compilations are queued.

`serve` answers unauthenticated `GET /metrics` on `metrics_port` with
`code_cache_size_bytes` and `code_cache_removals_total`, both labelled
`runtime_mode="wasm"`, as defined by the
[runtime metric catalogue revision 1.2](runtime-metrics/v1.2/README.md). If the port cannot be bound, the worker logs
`metrics_unavailable` and serves without it.

## Readiness after a start (#560)

Versions 2 and 3 additionally accept the following optional key. Version 1 rejects it and does
not wait.

| key | unit | default | meaning |
| --- | --- | --- | --- |
| ready_after_prepare_ms | ms | 0 | The longest `readiness_probe_path` stays 503 after a start while the components then present are prepared. `0` to `1800000`; `0` does not wait. |

A negative value, a larger one or one that is not an integer stops the start, and
`--check-config` refuses it, with `ready_after_prepare_ms: must be an integer from 0 to 1800000`.
The `effective` output of `--check-config` holds the key, also when it is left at `0`. See
[readiness after a start](worker-execution-api/execution-api-v1.md#readiness-after-a-start-560).

## Dispatcher identity (#508)

Versions 2 and 3 additionally accept the closed `service_identity` table described
in [mandatory dispatcher verification](worker-execution-api/dispatcher-identity.md).
`serve` requires this policy; version 1 cannot serve the network execution API.
There is no authentication disable switch. The service-identity-v2 commit and hash
are pinned in [worker-execution-api](worker-execution-api/execution-api-v1.md).

## Workspace secrets

Versions 2 and 3 additionally accept the optional string `secrets_endpoint`: the full URL the
worker posts to for the [workspace secrets](worker-execution-api/execution-api-v1.md#workspace-secrets)
of an execution. It is one cluster-internal `http` or `https` URL without user information,
query or fragment; `https` is verified against the system's roots. Version 1 refuses the key.
The [egress] allow list does not apply to it and it grants guests no destination. Without it an
execution that names secrets ends `SECRET_UNAVAILABLE` and every other execution is unchanged.
The signed execution credential travels to this address, so `http` is accepted only for a
`*.svc` or `*.svc.cluster.local` host; anything else needs `https`, and the worker refuses to
start otherwise. With the key set it makes its process not dumpable and sets its core file limit
to zero before it serves, or does not start. The pod's network policy must let the worker reach
that address.

For example: `secrets_endpoint = "http://falcone.example.svc.cluster.local:8080/internal/host-secrets"`.

## Interactive admission and probes (#513)

Version 2 and 3 additionally accept optional `interactive_profiles` (array of
strings, exact `name@version` identifiers, for example `["python@1"]`). This is
an additive extension of these versions; existing worker 0.2.0 configurations
still load. Version 1 remains closed. Absent means unchanged interactive
admission; an empty list refuses every interactive execution. Jobs continue to
use only `job_profiles`. Rejection precedes artifact loading, compilation and
instantiation and uses HTTP 409 `runtime_mode_not_supported`, reason
`profile_not_admitted`, non-retryable.

`serve` binds `probe_port` separately from `listen_port` and `control_port`.
Unauthenticated GET requests to `startup_probe_path` (default `/startupz`) and
`readiness_probe_path` (default `/readyz`) return 200 only while both dependencies
are accessible, otherwise 503. With `ready_after_prepare_ms` above `0` the readiness path,
not the startup path, also [waits after a start](#readiness-after-a-start-560). Liveness is fixed at `GET /livez` (no additional
configuration key); it returns 200 independently of dependencies. Other methods
and paths, including execute, cancel and update, return 404 on this listener.
Execute and control listeners continue to refuse all probe paths.

Policy reachability uses `server::identity::Verifier::ready`: every configured
service-identity issuer must return a fresh, valid JWKS using the existing
bounded `identity::fetch` implementation. It does not use or alter the token
cache. This is reachability and JWKS parsing, not proof that any particular
dispatcher token will authorize. Artifact reachability uses
`server::platform::LocalPlatform::ready`: opening the configured `artifact_path`
as a directory must succeed. There was no aggregate artifact-store health
protocol; this checks local directory access only, not the existence, signature,
or readability of every revision. Other `Platform` implementations without a
readiness implementation fail closed. No Falcone API health endpoint is assumed.
Probe checks do not implement draining (#155).

For #506 set `probe_port`, `startup_probe_path` and `readiness_probe_path`, target
those paths on that port, and use `/livez` for liveness. For a python-only pool
also set `interactive_profiles = ["python@1"]` (using its actual pinned version)
in a version 2 or 3 file and configure `service_identity` and `artifact_path`.

### Bounded parallel preparation (versions 2 and 3)

| Key | Unit | Default | Meaning |
| --- | --- | --- | --- |
| compile_threads | threads | container CPU quota | Integer from 1 to 8. Omitted: floor the container's cgroup CPU quota, bounded to 1–4. Unlimited or unreadable quota uses 1. Version 1 refuses this key. |

For example, `compile_threads = 4` selects exactly four threads in the trusted
compile child. `compile_threads = 1` selects serial Wasmtime compilation.
`--check-config` reports the resolved count and refuses invalid values with
`compile_threads: must be an integer from 1 to 8`. CPU quotas of 0.5 and 2 resolve
to 1 and 2 threads respectively; node CPU count is never used.

The serving engine explicitly disables parallel compilation and still only loads
verified platform-produced cache entries. Each compile child owns its own bounded
Rayon pool and runs at nice priority 10, inherited by its threads. Priority alone
does not reserve CPU under a shared container quota: qualify concurrent invocation
latency under the deployment's actual CPU limit before rollout.

The child also bounds glibc's `MALLOC_ARENA_MAX` to `compile_threads`. A single
arena made four compiler threads contend on allocation in the representative
runtime measurements. One arena per compiler thread removes that bottleneck;
the existing address-space limit still covers every arena and thread stack.

The existing CPU, address-space and wall-clock budgets are unchanged. Linux
`RLIMIT_CPU` accounts for all compiler threads together. `RLIMIT_AS` includes their
stacks and bounded allocator arena reserves.
Cancellation and deadline termination kill and reap the child, ending all its
threads. A successful child emits one parent-side `component_prepared` line with
source digest, source size in bytes, elapsed seconds and thread count, without
request content or credentials.

Thread count is not part of the engine configuration or cache key. The scheduling
feature changes neither code-generation options nor the cache format; existing trusted
entries remain eligible under the existing authentication policy. Changing the
count requires restarting the worker. Roll back with `compile_threads = 1` or the
previous worker image. Deployment remains subject to operator approval.
