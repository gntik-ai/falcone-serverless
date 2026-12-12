# OCI shim job configuration

Contract version: v1

OCI execution remains disabled in the worker. This configuration and its outcome
semantics are contract fixtures for the future trusted shim, not authorization
to execute native tenant code in this process.

The closed JSON object contains only `job_profiles`, using exactly the worker
version 3 policy: exact `name@version` keys, mandatory `wasm` and `oci` entries,
each containing only `max_runtime`, an integer number of milliseconds in
`1..=2592000000`. No default, unlimited sentinel or missing profile is accepted.
The shim selects `oci`; the worker selects `wasm`.

An accepted job's clock starts at admission. Its runtime deadline is independent
of HTTP connection deadlines, disconnects and interactive timeout budgets.
At elapsed time >= max_runtime the shim must cancel the attempt, stop its tenant
container through the restricted execution lifecycle and report
`execution_failed/max_runtime_exceeded`, non-retryable. It must not forward late
results or classify this as retryable timeout. Explicit cancellation remains
available. Durable recording and delivery are Falcone's responsibility.

`job-runtime-fixtures.json` exercises the config and elapsed-time semantics
without starting an OCI container; the OCI execution guard remains in place.
