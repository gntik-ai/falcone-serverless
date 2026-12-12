# Runtime readiness report

Snapshot: 2026-12-12. Machine-readable source: [readiness.yaml](readiness.yaml)
(JSON syntax, a YAML 1.2 subset; no YAML parser dependency is needed).

Coverage is every `type: story` in [the backlog](../backlog.json), including
cross-repository capabilities. Status applies to the whole story, not individual
acceptance criteria. `designed` means the approved design exists but full story
implementation is not evidenced here; it does not mean no code exists.
`implemented` means delivered artifacts support the story, without live qualification.
`qualified-on-live-cluster` requires a linked, passing fs-test qualification record.
ADRs, contract reviews, merged changes and test source alone never establish live qualification.

No story currently has sufficient committed live qualification evidence. The
[WAS-01 report instructions](../qualification/was-01/README.md) describe a harness,
not a passing runtime qualification. Local and cluster-gated tests are present for
execution, limits, capabilities and language profiles, but do not by themselves
establish completion of their encompassing stories. MIG-01 has delivered architecture
and a frozen contract inventory, but the inventory still marks exact route discovery
and other surfaces as proposed. Full story completion is therefore not claimed.
All rows currently remain at designed; partial implementations are linked where
available, and no whole-story implemented status is inferred from contract tests.

## Knative-retirement blockers

- MIG-02/MIG-03: no linked certification proving every live consumer and workflow
  revision pin has migrated, or proving removable resources are owned and unused.
- WAS-01/WAS-03, RUN-01/02/03 and SEC-02/03: restricted runtime, isolation,
  limits, cancellation, capability controls and supported language/package matrix
  need dated live qualification. k3s evidence cannot establish real OpenShift support.
- INV-03, JOB-02/03, OPS-02/03: WebSocket SLOs, long-job checkpoint recovery,
  mixed load, HA, restore and upgrade qualification remain unproven here.
- API, invocation, events, workflows, tenant quotas, storage and observability
  need end-to-end Falcone integration evidence. Their platform implementation is
  owned by `gntik-ai/falcone`; deployment projections belong to `falcone-charts`.
- OCI-07/09 and CAT lifecycle: unsupported Wasm workloads remain blockers until
  explicitly classified and migrated to an authorized, qualified OCI path.
  OCI is never an automatic fallback. No unresolved workload may be omitted.

## Evidence maintenance

The Go doc-drift test runs in the existing `go test ./...` CI command. It enforces
complete story coverage, unique IDs, valid statuses, existing evidence files and
exact report rows. To promote a row, update both files. Qualification records must
be repository-local JSON files under `docs/qualification/`, with `date` (YYYY-MM-DD),
`cluster_version` (exact gitVersion, including vendor suffix), `namespace_mode`
(`create` or `shared`), `namespace`, `stories` (covered IDs), `result: "passed"`, and
`evidence` (nonempty repository-local paths to retained, sanitized fs-test results).
A harness README, ADR or merge record is not a qualification record. Do not retain
credentials. Shared mode must record the namespace actually used. Qualification
covers only the recorded cluster/version/mode; broader support requires further runs.

## Capability inventory

| Story | Capability | Status | Evidence |
| --- | --- | --- | --- |
| API-01 | Preserve the Functions API and add CLI operations | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| API-02 | Deliver language starters and declarative manifests | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| API-03 | Integrate runtime status, console and SDK schemas | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| RUN-01 | Implement Wasmtime execution and qualified source adapters | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/guest_execute.rs](../../worker/tests/guest_execute.rs), [worker/tests/cluster_guest_execute.rs](../../worker/tests/cluster_guest_execute.rs) |
| RUN-02 | Enforce guest and host limits with safe draining | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/limits_cancellation.rs](../../worker/tests/limits_cancellation.rs), [worker/tests/cluster_limits_cancellation.rs](../../worker/tests/cluster_limits_cancellation.rs) |
| RUN-03 | Enforce fresh instances and runtime support policy | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/code_cache.rs](../../worker/tests/code_cache.rs), [worker/tests/cluster_code_cache.rs](../../worker/tests/cluster_code_cache.rs) |
| DEP-01 | Build and verify Wasm function artifacts | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| DEP-02 | Implement revisions, weighted rollout and rollback | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| DEP-03 | Reconcile worker pools and collect artifacts safely | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| INV-01 | Implement authenticated sync and durable async invocation | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| INV-02 | Implement bounded admission and worker-pool activation | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| INV-03 | Preserve WebSocket behavior and benchmark message routing | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| EVT-01 | Implement CloudEvents adapters and trigger management | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| EVT-02 | Implement retry, deduplication, DLQ and replay | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| EVT-03 | Integrate schedules and ordered dispatch | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| WF-01 | Preserve functions.invoke and retry identity | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| WF-02 | Coordinate revision pins, retries and cancellation | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| WF-03 | Expose scoped workflow start and signal operations | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| SEC-01 | Implement Keycloak verification and Falcone authorization | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| SEC-02 | Qualify restricted pods and the application sandbox | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| SEC-03 | Secure host capabilities, egress and audit | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/cluster_capability_gates.rs](../../worker/tests/cluster_capability_gates.rs) |
| TEN-01 | Implement tenant scoping and namespace bindings | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| TEN-02 | Enforce Falcone-owned quotas and workload fairness | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| TEN-03 | Implement suspension and durable scoped cleanup | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| STO-01 | Implement Wasm artifact, checkpoint and scoped S3 storage | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| STO-02 | Bridge storage events and rotate OpenBao secrets | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| STO-03 | Implement durable invocation metadata and outbox recovery | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OBS-01 | Add tenant-scoped logs and distributed tracing | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OBS-02 | Deliver metrics, dashboards and operational alerts | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OBS-03 | Add auditable metering and retention controls | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OPS-01 | Package namespace-only installation and resource ownership | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OPS-02 | Implement HA and the integration CI gate | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OPS-03 | Prove restore, upgrades and safe uninstall | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| MIG-01 | Freeze Falcone contracts and accept Option A architecture | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/contract_inventory.rs](../../worker/tests/contract_inventory.rs), [docs/architecture-review.md](../../docs/architecture-review.md), [docs/contracts/falcone-contract-inventory.md](../../docs/contracts/falcone-contract-inventory.md) |
| MIG-02 | Implement backend selection and staged tenant migration | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| MIG-03 | Certify Wasm compatibility and retire owned Knative resources | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| WAS-01 | Prove restricted OpenShift execution feasibility | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/was01_cluster.rs](../../worker/tests/was01_cluster.rs), [docs/qualification/was-01/README.md](../../docs/qualification/was-01/README.md) |
| WAS-02 | Specify host capabilities and safe artifact loading | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/wit_contract.rs](../../worker/tests/wit_contract.rs), [worker/tests/wasi_host.rs](../../worker/tests/wasi_host.rs) |
| WAS-03 | Qualify language profiles and legacy compatibility | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md), [worker/tests/cluster_profile_go.rs](../../worker/tests/cluster_profile_go.rs), [worker/tests/cluster_profile_javascript.rs](../../worker/tests/cluster_profile_javascript.rs) |
| JOB-01 | Implement asynchronous analysis jobs and checkpoint contracts | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| JOB-02 | Recover and cancel analysis jobs through Temporal | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| JOB-03 | Qualify mixed interactive and long-running load | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0001-execution-model-option-a.md](../../docs/adr/0001-execution-model-option-a.md) |
| OCI-01 | Authorize OCI mode per tenant and project | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-02 | Declare runtime mode and the OCI function contract | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md), [worker/tests/oci_function_contract.rs](../../worker/tests/oci_function_contract.rs) |
| OCI-03 | Intake catalog-derived and BYO images | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-04 | Serve OCI invocations through a trusted shim | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-05 | Reconcile restricted single-revision OCI pools | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-06 | Give OCI functions capabilities without credentials | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-07 | Qualify OCI isolation and record the accepted risk | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-08 | Meter, limit and observe OCI execution | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-09 | Use OCI as the explicit migration path | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| OCI-10 | Develop and deploy OCI functions | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| CAT-01 | Model the global catalog with visibility | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md), [worker/tests/base_catalog_contract.rs](../../worker/tests/base_catalog_contract.rs) |
| CAT-02 | Select existing bases | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| CAT-03 | Create bases from recipes | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md), [worker/tests/base_recipe_contract.rs](../../worker/tests/base_recipe_contract.rs) |
| CAT-04 | Manage base lifecycle and versions | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| CAT-05 | Use catalog bases in functions and revisions | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
| CAT-06 | Superadmin catalog console | designed | [docs/falcone-serverless-design.md](../../docs/falcone-serverless-design.md), [docs/adr/0010-oci-execution-mode-and-base-catalog.md](../../docs/adr/0010-oci-execution-mode-and-base-catalog.md) |
