# WAS-03 fresh-instance and recovery qualification

Run ordinary Rust tests for fast feedback. The local host probes and embedded-runner smoke
exercise do not produce cluster passing evidence. The opt-in cluster case emits one JSONL
`Evidence` record per case (including explicit `unverified` records when unavailable):

```sh
FS_TEST_CLUSTER=1 FS_TEST_WAS03_IMAGE=registry.example/qualification@sha256:<digest> \
  cargo test --locked -p falcone-serverless-worker --test cluster_leakage_recovery \
  -- --ignored --exact cluster_leakage_recovery --nocapture
```

The administrator must build and publish `worker/qualification/Containerfile` from this
checkout. No image is built, pushed, inferred from a mutable tag or borrowed from another
release by this harness. Preserve the JSONL records with the WAS-03 security review. A green
ordinary test run is not production qualification: inspect the individual record results.
No cluster passing evidence has been committed.

Following the December 14 administrator decision, this suite only uses
`in-falcone-staging`. It never creates or deletes a namespace. Every created pod has a
unique `fs-test-was03-*` name and `falcone.test/run` ownership label. Cleanup checks both
label and UID, then deletes with UID and resource-version preconditions, on success, error or panic. A hard
process abort cannot run destructors; operators may remove only the matching run's pod.
Existing namespace guards also accept this exact staging name for shared-mode suites;
other namespaces remain refused. No existing namespace or workload is relabelled.

The manifest has Pod Security restricted settings, seccomp RuntimeDefault, a random
non-root UID, read-only root filesystem, no service-account token, and a bounded emptyDir
for trusted harness/worker scratch. A server-side dry run with `privileged: true` must be
rejected explicitly by **PodSecurity restricted** to pass the admission case. RBAC,
network errors and other admission errors do not count as that evidence. The suite does
not change the staging namespace's admission policy.

`markers.wat` imports only `falcone:host/storage@0.2.0` from `worker/wit/host.wit`.
It seeds linear memory, a mutable global and an execution-scoped object handle. The probe
reads the same memory/global locations and attempts to use the exact canonical handle
index returned by A before opening any resource in B. A reused-instance negative control
observes the marker and can use that handle; fresh instances must find zero markers and
reject the handle. Parallel probes keep both seeded stores alive. Failure preconditions
are an actual guest trap, host-enforced memory ceiling and cancellation after a storage
write binding signals entry. The cancelled binding is released and its destruction is
observed before the fresh probe. No guest filesystem interface is installed: the separate
filesystem case proves filesystem imports are rejected. This is capability rejection
evidence, **not** evidence that a guest-created temporary-file marker was cleaned up;
that literal issue criterion cannot be exercised through the current WIT contract.

The cluster runner also invokes the production execution API suite's explicit process-owner
crash test. It starts the production worker binary shipped in the same pinned image, fills
its execution slots, kills and reaps that process, and requires the pending connections to
produce no success. It restarts with the same configuration, requires cancel of the killed
attempts to return not-found, then requires a new invocation to succeed. Recovery duration
is recorded, with a generous observation deadline rather than a performance acceptance
bound. It never kills an external worker or a selected pod. Connection loss is uncertain;
this test does not claim that external effects were rolled back or qualify Falcone's
Temporal/dispatcher replay policy. Those platform behaviors belong to gntik-ai/falcone.

Evidence includes case id, passed/failed/unverified result, API-reported cluster version,
namespace, qualification image digest (which contains the worker binary), SHA-256 digests of the
embedded marker fixture, execution API fixture source and WIT contract, start/end Unix milliseconds and recovery milliseconds. Only known
case results and numeric recovery values are accepted from pod logs; raw logs, guest data,
Kubernetes errors and credentials are never forwarded into evidence. Missing image or
unreachable API leaves every live case unverified. The pod must report fixture digests matching this checkout. Missing/duplicate case records or a
failed fixture process cannot produce a passed qualification result.
