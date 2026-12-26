# Wasm attempt usage v1

The worker emits one `wasm_attempt_usage.v1` JSON fact to stderr for each registered
Wasm attempt, including failures before guest execution and cancellations. Embedders
can implement `Platform::usage` to route these facts to their collector. Admission
refusals and duplicate requests for an already running attempt do not create facts.
Facts are independent events, never aggregated by logical key. Collectors should
retain the tenant, workspace, activation and attempt IDs as the attempt identity.

`logical_key` is the invocation context's invocation key. `retry_ordinal` is the
request's one-based attempt number minus one. The worker preserves these supplied
identifiers; it does not allocate retry identities or decide whether to retry.

`cold_start` is true when the validated component required compilation, false when
loaded from the trusted cache, and null if loading did not complete successfully.
Several invocations joining one shared compilation can each report `cold_start: true`.
`load_duration_ns` measures supervised validation, compilation or cache loading,
including time queued behind compilation of other digests and waiting for shared compilation,
including an interrupted load; null means that phase never began.
`execution_duration_ns` measures instantiation and handler execution, and is zero
if execution never began. Durations use the worker's monotonic clock. Timeouts and
other unsuccessful outcomes are `failed`; explicit cancellations are `cancelled`.

The closed JSON schema excludes prices, rates, currencies and billing decisions.
Falcone configuration alone determines charging. These completion events do not
promise durable delivery across a worker process crash.

For Temporal `functions.invoke` dispatches, `activity` records `workflow_id`,
`run_id` and `activity_id` from the trusted dispatcher. It is omitted for callers
without Temporal context. These identifiers and the logical key are shared by
retries; each retry has its own attempt ID and retains the admitted revision.
Neither these identifiers nor workspace scope are derived from task parameters.
Execute-message parsing and protocol admission refusals (including workspace
mismatches) emit a separate `execution_rejected.v1` audit event through
`Platform::rejected`, containing the fixed refusal code and reason only.
